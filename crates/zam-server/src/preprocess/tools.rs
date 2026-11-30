//! Действия препроцессинга над памятью от имени запроса (M8.4 §4 пп. 1–2, §7): затравка без
//! модели ([`ApiTools::seed`]) и действия модели (`search | read | symbol | links`,
//! [`super::engine::Tools`]).
//!
//! - Поиск и чтение — внутренние вызовы `POST /search` и `POST /read` **с принципалом запроса**:
//!   область токена (M8.2), доступ к решениям, Human по токену — как у агента. Без сессии
//!   (`X-Zam-Session` снят): показ отмечает только итог `/recall` — выданные выдержки.
//! - Связи — `GET /nodes|entries/{id}/links` и `…/backlinks` тем же путём; символы — карта кода
//!   решения запроса (`zam_store::code::code_symbols_named`).
//! - **Маска секретов** — у всего, что уходит модели и агенту (заголовок, фрагмент, текст):
//!   [`crate::api::agent_view::mask`] для любого принципала (как подсказки `/recall`), метки вида
//!   правки `‹secret-T-N›` — общей `‹secret›` (справка — не текст для правки).
//! - Затравка (§4 п. 1): гибридный поиск по началу запроса (до 20 карточек), точные
//!   идентификаторы ([`super::idents`]) — чтение по id, поиск по пути, `qual`, коду ошибки и
//!   слову в кавычках, символы карты; затем чтение с фокусом первых улик (их единицы модель видит
//!   сразу — шаг «прочитать» не нужен) **[решение исполнителя M8.4]**.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::time::Instant;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{Db, EntryKind, RECALL_PART, SeenKey, SeenTarget, WHOLE_TARGET};

use super::engine::Tools;
use super::idents::Idents;
use super::plan::Action;
use super::{Evidence, Loc, Origin, cert_short};
use crate::app::AppState;
use crate::auth::Principal;
use crate::check::Accounting;

/// Карточек поиска затравки.
pub const SEED_TOP_K: usize = 20;
/// Карточек поиска действия модели.
pub const ACTION_TOP_K: usize = 8;
/// Карточек поиска по точному идентификатору.
pub const IDENT_TOP_K: usize = 5;
/// Запросов поиска по точным идентификаторам в затравке.
pub const IDENT_QUERIES: usize = 2;
/// Улик затравки, читаемых сразу (с фокусом по запросу).
pub const SEED_READ: usize = 3;
/// Токенов текста одной прочитанной улики — не больше.
pub const READ_TOKENS: usize = 900;
/// Символов фокуса чтения из запроса.
pub const FOCUS_CHARS: usize = 300;
/// Символов карты на имя.
pub const SYMBOLS_MAX: usize = 5;
/// Связей одной улики.
pub const LINKS_MAX: usize = 8;
/// Корней решения в контексте модели.
pub const ROOTS_MAX: usize = 8;
/// Виды целей поиска модели (`filters.kinds`).
pub const SEARCH_KINDS: [&str; 7] = [
    "note",
    "insight",
    "changelog",
    "release",
    "term",
    "task",
    "question",
];
/// Виды затравки.
const SEED_KINDS: [&str; 5] = ["note", "insight", "changelog", "term", "task"];

/// Цель области запроса: владелец базы, база, пространства.
#[derive(Clone)]
pub struct TargetLite {
    pub owner: Id,
    pub db: Db,
    pub spaces: Vec<Id>,
}

/// Сессия запроса (учёт выданного): база, id, эпоха.
#[derive(Clone)]
pub struct SessionLite {
    pub db: Db,
    pub id: String,
    pub epoch: u32,
}

/// Действия от имени запроса (см. модуль).
pub struct ApiTools {
    pub st: AppState,
    pub p: Principal,
    /// Заголовки запроса без `X-Zam-Session` (решение тела — уже в `solution`).
    pub headers: HeaderMap,
    pub solution: Option<String>,
    pub targets: Vec<TargetLite>,
    /// Карта кода решения запроса: база владельца и GUID.
    pub code: Option<(Db, String)>,
    /// Пространство решения: цель и id (корни решения).
    pub solution_space: Option<(usize, Id)>,
    pub session: Option<SessionLite>,
}

/// Метки вида правки `‹secret-…›` → `‹secret›`.
fn plain_marks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("‹secret-") {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        match after.find('›') {
            Some(j) => {
                out.push_str("‹secret›");
                rest = &after[j + '›'.len_utf8()..];
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Текст модели и агенту: маска секретов (любой принципал) и общие метки.
pub fn masked(s: &str) -> String {
    plain_marks(&crate::api::agent_view::mask(s))
}

fn one_line(s: &str) -> String {
    s.replace([zam_store::MARK_START, zam_store::MARK_END], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn json_of(r: Result<Response, crate::error::ApiError>) -> Option<Value> {
    let resp = r.ok()?;
    if resp.status() != StatusCode::OK {
        return None;
    }
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Ссылка агенту на запись по виду (`insight` → `i:`); неизвестный вид — `e:`.
fn entry_ref(kind: &str, id: &str) -> String {
    let letter = EntryKind::parse(kind).map_or("e", EntryKind::ref_letter);
    format!("{letter}:{id}")
}

impl ApiTools {
    fn target_of_space(&self, space: Id) -> Option<usize> {
        self.targets.iter().position(|t| t.spaces.contains(&space))
    }

    /// Улика из карточки поиска (`format: json`); вложения, папки и отчёты — мимо.
    fn card(&self, it: &Value, origin: Origin) -> Option<Evidence> {
        let kind = it["kind"].as_str().unwrap_or_default();
        let (id, tref, title) = match (it["entry_id"].as_str(), it["node_id"].as_str(), kind) {
            (Some(eid), _, k) if k != "report" => {
                let id: Id = eid.parse().ok()?;
                (
                    entry_ref(k, eid),
                    TargetRef {
                        kind: TargetKind::Entry,
                        id,
                    },
                    it["title"].as_str().unwrap_or_default().to_string(),
                )
            }
            (None, Some(nid), "note") if it.get("attachment_id").is_none() => {
                let id: Id = nid.parse().ok()?;
                let path = it["path"].as_str().unwrap_or_default();
                let hp = it["heading_path"].as_str().unwrap_or_default();
                let title = if hp.is_empty() {
                    path.to_string()
                } else {
                    format!("{path} › {hp}")
                };
                (
                    format!("n:{nid}"),
                    TargetRef {
                        kind: TargetKind::Node,
                        id,
                    },
                    title,
                )
            }
            _ => return None,
        };
        let shown_kind = match it["insight_kind"].as_str().filter(|s| !s.is_empty()) {
            Some(ik) => format!("{kind}/{ik}"),
            None => kind.to_string(),
        };
        let mut e = Evidence::new(id, shown_kind, masked(&title));
        e.cert = it["certainty"].as_str().and_then(cert_short);
        let snip = it["snippet"]
            .as_str()
            .or_else(|| it["l0"].as_str())
            .unwrap_or_default();
        e.snippet = masked(&one_line(snip));
        e.tokens = it["tokens"].as_u64().unwrap_or(0) as usize;
        e.origin = origin;
        e.loc = it["space"]["id"]
            .as_str()
            .and_then(|s| s.parse::<Id>().ok())
            .and_then(|s| self.target_of_space(s))
            .map(|target| Loc {
                target,
                tref,
                rev: it["rev"].as_i64().unwrap_or(0),
            });
        Some(e)
    }

    /// Внутренний `POST /search` (см. модуль) — улики карточек.
    pub async fn search(
        &self,
        query: &str,
        kinds: &[&str],
        insight_kinds: &[String],
        top_k: usize,
        origin: Origin,
        until: Instant,
    ) -> Vec<Evidence> {
        let query: String = query
            .chars()
            .take(zam_store::search::QUERY_MAX_CHARS)
            .collect();
        if query.trim().is_empty() {
            return Vec::new();
        }
        let mut filters = json!({"kinds": kinds});
        if !insight_kinds.is_empty() {
            filters["insight_kinds"] = json!(insight_kinds);
        }
        let body = json!({
            "query": query,
            "scope": {"solution": self.solution, "include_knowledge": true, "include_rules": true},
            "filters": filters,
            "mode": "brief",
            "top_k": top_k,
            "budget_tokens": 4000,
            "brief_min_rel": 0.0,
            "rerank": "off",
            "skip_seen": false,
            "no_cache": true,
            "format": "json",
        });
        let fut = crate::api::search::search_with(
            State(self.st.clone()),
            self.p.clone(),
            self.headers.clone(),
            None,
            Ok(Bytes::from(body.to_string())),
            None,
            Accounting::Normal,
        );
        let Ok(r) = tokio::time::timeout_at(until, fut).await else {
            return Vec::new();
        };
        let Some(v) = json_of(r).await else {
            return Vec::new();
        };
        v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|it| self.card(it, origin))
            .collect()
    }

    /// Где лежит запись или узел `tref`: цель области и ревизия.
    async fn locate(&self, tref: TargetRef) -> Option<(usize, i64)> {
        for (i, t) in self.targets.iter().enumerate() {
            let found = match tref.kind {
                TargetKind::Node => zam_store::get_node(&t.db, tref.id)
                    .await
                    .ok()
                    .filter(|n| t.spaces.contains(&n.space_id))
                    .map(|n| n.current_rev),
                TargetKind::Entry => zam_store::get_entry(&t.db, tref.id)
                    .await
                    .ok()
                    .filter(|e| t.spaces.contains(&e.space_id))
                    .map(|e| e.rev),
                TargetKind::Attachment => None,
            };
            if let Some(rev) = found {
                return Some((i, rev));
            }
        }
        None
    }

    /// Внутренний `POST /read`: `(id, фокус)` → элементы ответа по порядку (ошибка элемента —
    /// без текста).
    async fn read_items(&self, items: &[(String, Option<String>)], until: Instant) -> Vec<Value> {
        if items.is_empty() {
            return Vec::new();
        }
        let list: Vec<Value> = items
            .iter()
            .map(|(id, focus)| match focus {
                Some(f) => json!({"id": id, "focus": f, "max_tokens": READ_TOKENS}),
                None => json!({"id": id, "max_tokens": READ_TOKENS}),
            })
            .collect();
        let body = json!({
            "items": list,
            "format": "json",
            "budget_tokens": READ_TOKENS * items.len(),
        });
        let fut = crate::api::read::read(
            State(self.st.clone()),
            self.p.clone(),
            self.headers.clone(),
            None,
            Ok(Bytes::from(body.to_string())),
        );
        let Ok(r) = tokio::time::timeout_at(until, fut).await else {
            return Vec::new();
        };
        let Some(v) = json_of(r).await else {
            return Vec::new();
        };
        v["items"].as_array().cloned().unwrap_or_default()
    }

    /// Текст элемента чтения (`text` или `content`), с маской.
    fn item_text(it: &Value) -> Option<String> {
        let t = it["text"].as_str().or_else(|| it["content"].as_str())?;
        let t = masked(t);
        (!t.trim().is_empty()).then_some(t)
    }

    /// Улика из элемента чтения по id (затравка и `read` по ссылке): заголовок, вид, место.
    async fn read_evidence(&self, it: &Value, origin: Origin) -> Option<Evidence> {
        if it.get("error").is_some() {
            return None;
        }
        let reference = it["ref"].as_str()?;
        let kind = it["kind"].as_str().unwrap_or("note");
        let title = match (it["title"].as_str(), it["path"].as_str()) {
            (Some(t), _) => t.to_string(),
            (None, Some(p)) => match it["section"].as_str() {
                Some(s) => format!("{p} › {s}"),
                None => p.to_string(),
            },
            _ => reference.to_string(),
        };
        let (letter, raw) = reference.split_once(':')?;
        let id: Id = raw.parse().ok()?;
        let tref = TargetRef {
            kind: if letter == "n" {
                TargetKind::Node
            } else {
                TargetKind::Entry
            },
            id,
        };
        let mut e = Evidence::new(
            reference,
            if kind == "node" { "note" } else { kind },
            masked(&title),
        );
        e.cert = it["certainty"].as_str().and_then(cert_short);
        e.tokens = it["tokens"].as_u64().unwrap_or(0) as usize;
        e.text = Self::item_text(it);
        e.snippet = e
            .text
            .as_deref()
            .map(|t| one_line(t).chars().take(160).collect())
            .unwrap_or_default();
        e.origin = origin;
        e.loc = self
            .locate(tref)
            .await
            .map(|(target, rev)| Loc { target, tref, rev });
        Some(e)
    }

    /// Символы карты кода по именам и путям — улики `code` (текст — строка карты).
    async fn symbols(&self, names: &[String], paths: &[String], until: Instant) -> Vec<Evidence> {
        let Some((db, guid)) = &self.code else {
            return Vec::new();
        };
        if names.is_empty() && paths.is_empty() {
            return Vec::new();
        }
        let fut = zam_store::code::code_symbols_named(db, guid, names, paths, SYMBOLS_MAX);
        let Ok(Ok(hits)) = tokio::time::timeout_at(until, fut).await else {
            return Vec::new();
        };
        hits.into_iter()
            .map(|h| {
                let what = h
                    .sig
                    .as_deref()
                    .map(one_line)
                    .unwrap_or_else(|| h.qual.clone());
                let line = format!("{}:{} {} {what}", h.path, h.line, h.kind.as_str());
                let mut e = Evidence::new(
                    format!("{}#{}", h.path, h.qual),
                    "code",
                    masked(&format!("{}:{} {}", h.path, h.line, h.qual)),
                );
                e.snippet = masked(&line);
                e.text = Some(masked(&line));
                e.origin = Origin::Symbol;
                e
            })
            .collect()
    }

    /// Связи улики (исходящие и обратные) — улики без текста.
    async fn links(&self, target: &Evidence, until: Instant) -> Vec<Evidence> {
        let Some(loc) = target.loc else {
            return Vec::new();
        };
        let id = loc.tref.id.to_string();
        let (st, p, h) = (&self.st, &self.p, &self.headers);
        let calls = async {
            match loc.tref.kind {
                TargetKind::Node => {
                    let a = crate::api::graph::node_links(
                        State(st.clone()),
                        p.clone(),
                        h.clone(),
                        Path(id.clone()),
                    )
                    .await;
                    let b = crate::api::graph::node_backlinks(
                        State(st.clone()),
                        p.clone(),
                        h.clone(),
                        Path(id.clone()),
                    )
                    .await;
                    vec![a, b]
                }
                TargetKind::Entry => {
                    let a = crate::api::graph::entry_links(
                        State(st.clone()),
                        p.clone(),
                        h.clone(),
                        Path(id.clone()),
                    )
                    .await;
                    let b = crate::api::graph::entry_backlinks(
                        State(st.clone()),
                        p.clone(),
                        h.clone(),
                        Path(id.clone()),
                    )
                    .await;
                    vec![a, b]
                }
                TargetKind::Attachment => Vec::new(),
            }
        };
        let Ok(results) = tokio::time::timeout_at(until, calls).await else {
            return Vec::new();
        };
        let mut out: Vec<Evidence> = Vec::new();
        for r in results.into_iter().flatten() {
            for n in r.0["nodes"].as_array().into_iter().flatten() {
                if out.len() >= LINKS_MAX || n["deleted"].as_bool() == Some(true) {
                    continue;
                }
                let Some(tref) = n["ref"].as_str().and_then(|s| s.parse::<TargetRef>().ok()) else {
                    continue;
                };
                let space = n["space_id"].as_str().and_then(|s| s.parse::<Id>().ok());
                let target_i = space.and_then(|s| self.target_of_space(s));
                let (id, kind) = match tref.kind {
                    TargetKind::Node => (format!("n:{}", tref.id), "note".to_string()),
                    TargetKind::Entry => {
                        let k = match target_i {
                            Some(i) => zam_store::get_entry(&self.targets[i].db, tref.id)
                                .await
                                .ok()
                                .map(|e| e.kind.as_str().to_string()),
                            None => None,
                        }
                        .unwrap_or_else(|| "insight".into());
                        (entry_ref(&k, &tref.id.to_string()), k)
                    }
                    TargetKind::Attachment => continue,
                };
                if out.iter().any(|e| e.id == id) || id == target.id {
                    continue;
                }
                let title = n["path"]
                    .as_str()
                    .or_else(|| n["title"].as_str())
                    .unwrap_or_default();
                let mut e = Evidence::new(id, kind, masked(title));
                e.cert = n["certainty"].as_str().and_then(cert_short);
                e.snippet = format!("linked to E{}", target.label);
                e.origin = Origin::Links;
                e.loc = target_i.map(|t| Loc {
                    target: t,
                    tref,
                    rev: 0,
                });
                out.push(e);
            }
        }
        out
    }

    /// Корни решения запроса строками `путь — L0` (до [`ROOTS_MAX`]).
    pub async fn roots(&self, until: Instant) -> Vec<String> {
        let Some((i, space)) = self.solution_space else {
            return Vec::new();
        };
        let fut = zam_store::list_children(&self.targets[i].db, space, None, 1);
        let Ok(Ok(nodes)) = tokio::time::timeout_at(until, fut).await else {
            return Vec::new();
        };
        nodes
            .into_iter()
            .take(ROOTS_MAX)
            .map(|n| {
                let folder = n.kind == zam_store::NodeKind::Folder;
                let mut s = n.path.clone();
                if folder {
                    s.push('/');
                }
                if let Some(l0) = n.l0.as_deref().map(one_line).filter(|s| !s.is_empty()) {
                    let l0: String = l0.chars().take(80).collect();
                    s.push_str(" — ");
                    s.push_str(&l0);
                }
                masked(&s)
            })
            .collect()
    }

    /// Затравка без модели (см. модуль); `until` — её срок.
    pub async fn seed(&self, prompt: &str, idents: &Idents, until: Instant) -> Vec<Evidence> {
        let head: String = prompt
            .chars()
            .take(zam_store::search::QUERY_MAX_CHARS)
            .collect();
        let main = self.search(&head, &SEED_KINDS, &[], SEED_TOP_K, Origin::Seed, until);
        let queries = idents.queries(IDENT_QUERIES);
        let exact = futures_util::future::join_all(
            queries
                .iter()
                .map(|q| self.search(q, &SEED_KINDS, &[], IDENT_TOP_K, Origin::Seed, until)),
        );
        let by_id = async {
            let items: Vec<(String, Option<String>)> =
                idents.ids.iter().map(|id| (id.clone(), None)).collect();
            let mut out = Vec::new();
            for it in self.read_items(&items, until).await {
                if let Some(e) = self.read_evidence(&it, Origin::Seed).await {
                    out.push(e);
                }
            }
            out
        };
        let names = idents.symbol_names(prompt);
        let code = self.symbols(&names, &idents.paths, until);
        let (main, exact, by_id, code) = tokio::join!(main, exact, by_id, code);
        // порядок: прочитанные по id, затем точные совпадения, затем гибридный поиск, символы
        let mut out: Vec<Evidence> = Vec::new();
        for e in by_id
            .into_iter()
            .chain(exact.into_iter().flatten())
            .chain(main)
            .chain(code)
        {
            if !out.iter().any(|x| x.id == e.id) {
                out.push(e);
            }
        }
        // первые улики — сразу с текстом (фокус по запросу)
        let first: Vec<Evidence> = out
            .iter()
            .filter(|e| e.is_memory() && e.text.is_none())
            .take(SEED_READ)
            .cloned()
            .collect();
        let read = self.fetch_text(first, prompt, until).await;
        for r in read {
            if let Some(e) = out.iter_mut().find(|x| x.id == r.id) {
                e.text = r.text;
            }
        }
        out
    }

    /// Текст улик `evs` чтением с фокусом `focus` (первые [`FOCUS_CHARS`] символов).
    async fn fetch_text(&self, evs: Vec<Evidence>, focus: &str, until: Instant) -> Vec<Evidence> {
        let focus: String = focus
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(FOCUS_CHARS)
            .collect();
        let focus = (!focus.is_empty()).then_some(focus);
        let items: Vec<(String, Option<String>)> = evs
            .iter()
            .filter(|e| e.is_memory())
            .map(|e| (e.id.clone(), focus.clone()))
            .collect();
        let got = self.read_items(&items, until).await;
        let by_id: HashMap<String, &Value> = got
            .iter()
            .filter_map(|it| Some((it["id"].as_str()?.to_string(), it)))
            .collect();
        evs.into_iter()
            .map(|mut e| {
                if let Some(it) = by_id.get(&e.id) {
                    e.text = Self::item_text(it);
                    if let Some(t) = it["tokens"].as_u64().filter(|t| *t > 0) {
                        e.tokens = t as usize;
                    }
                }
                e
            })
            .collect()
    }
}

/// Ссылка памяти `<буква>:<id>` (не метка).
fn memory_ref(s: &str) -> Option<String> {
    let (l, id) = s.trim().split_once(':')?;
    (l.len() == 1 && id.parse::<Id>().is_ok()).then(|| s.trim().to_string())
}

impl Tools for ApiTools {
    async fn act(
        &self,
        a: Action,
        target: Option<Evidence>,
        task: String,
        until: Instant,
    ) -> Vec<Evidence> {
        match a {
            Action::Search {
                query,
                kinds,
                insight_kinds,
            } => {
                let kinds: Vec<&str> = SEARCH_KINDS
                    .iter()
                    .copied()
                    .filter(|k| kinds.iter().any(|x| x == k))
                    .collect();
                let kinds: Vec<&str> = if kinds.is_empty() {
                    SEED_KINDS.to_vec()
                } else {
                    kinds
                };
                let ik: Vec<String> = insight_kinds
                    .into_iter()
                    .filter(|k| crate::api::insights::INSIGHT_KINDS.contains(&k.as_str()))
                    .collect();
                self.search(&query, &kinds, &ik, ACTION_TOP_K, Origin::Search, until)
                    .await
            }
            Action::Read { id, focus, .. } => {
                let focus = focus.unwrap_or(task);
                match target {
                    Some(e) => {
                        let mut got = self.fetch_text(vec![e], &focus, until).await;
                        for e in &mut got {
                            e.origin = Origin::Read;
                        }
                        got.retain(|e| e.text.is_some());
                        got
                    }
                    None => {
                        let Some(r) = memory_ref(&id) else {
                            return Vec::new();
                        };
                        let f: String = focus.chars().take(FOCUS_CHARS).collect();
                        let items = self.read_items(&[(r, Some(f))], until).await;
                        let mut out = Vec::new();
                        for it in items {
                            if let Some(e) = self.read_evidence(&it, Origin::Read).await {
                                out.push(e);
                            }
                        }
                        out
                    }
                }
            }
            Action::Symbol { name } => {
                let path_like = super::idents::extract(&name);
                let names = if name.contains('/') || name.contains('\\') {
                    Vec::new()
                } else {
                    vec![name.trim().to_string()]
                };
                self.symbols(&names, &path_like.paths, until).await
            }
            Action::Links { id } => match target {
                Some(e) => self.links(&e, until).await,
                None => {
                    let Some(r) = memory_ref(&id) else {
                        return Vec::new();
                    };
                    // ссылка без улики: сначала узнать, где она
                    let items = self.read_items(&[(r, None)], until).await;
                    let mut out = Vec::new();
                    for it in items {
                        if let Some(e) = self.read_evidence(&it, Origin::Read).await {
                            out.extend(self.links(&e, until).await);
                            out.push(e);
                        }
                    }
                    out
                }
            },
        }
    }

    async fn fetch(&self, evs: Vec<Evidence>, focus: String, until: Instant) -> Vec<Evidence> {
        self.fetch_text(evs, &focus, until)
            .await
            .into_iter()
            .filter(|e| e.text.is_some())
            .collect()
    }

    async fn mark_seen(&self, evs: &mut [Evidence]) {
        let Some(s) = &self.session else {
            return;
        };
        let mut keys: Vec<(usize, SeenKey)> = Vec::new();
        for (i, e) in evs.iter().enumerate() {
            let Some(loc) = e.loc else {
                continue;
            };
            let owner = self.targets[loc.target].owner;
            for part in [RECALL_PART, WHOLE_TARGET] {
                keys.push((
                    i,
                    SeenKey {
                        owner_id: owner,
                        target: SeenTarget::Ref(loc.tref),
                        part: part.to_string(),
                    },
                ));
            }
        }
        if keys.is_empty() {
            return;
        }
        let list: Vec<SeenKey> = keys.iter().map(|(_, k)| k.clone()).collect();
        match zam_store::seen_revs(&s.db, &s.id, s.epoch, &list).await {
            Ok(m) => {
                for (i, k) in keys {
                    if m.contains_key(&k) {
                        evs[i].seen = true;
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "препроцессинг: выданное сессии не прочитано"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_marks_and_refs() {
        assert_eq!(
            plain_marks("ключ ‹secret-n1r2-3› и ‹secret› и ‹secret-x"),
            "ключ ‹secret› и ‹secret› и ‹secret-x"
        );
        let id = Id::new();
        assert_eq!(memory_ref(&format!(" i:{id} ")), Some(format!("i:{id}")));
        assert_eq!(memory_ref("E3"), None);
        assert_eq!(entry_ref("insight", "X"), "i:X");
        assert_eq!(entry_ref("bogus", "X"), "e:X");
    }
}
