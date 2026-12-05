//! Поиск и чтение препроцессинга от имени запроса (M8.4 §4 п. 1, §7): затравка без модели
//! ([`ApiTools::seed`]) и учёт выданного сессии ([`ApiTools::mark_seen`]).
//!
//! - Поиск и чтение — внутренние вызовы `POST /search` (`mode=chunks`: дословный текст листа с
//!   id источника и путём секции) и `POST /read` **с принципалом запроса**: область токена
//!   (M8.2), доступ к решениям, Human по токену — как у агента. Без сессии (`X-Zam-Session`
//!   снят): показ отмечает только итог `/recall` — выданные фрагменты.
//! - **Затравка** ([`ApiTools::seed`]; приёмы карты поискового движка владельца, задание
//!   координатора 2026-11-30): ключи запроса без модели ([`super::keys`]: IDF по словарю FTS5,
//!   MUST) и подзапросы — промпт целиком (гибрид, до 512 символов; он же с реранком, если ответ
//!   успевает к своему сроку — реранкер на CPU 1,5–10 с на 20 фрагментов по замеру стенда),
//!   первые [`super::keys::TOP_KEYS`] ключей текстом (гибрид: FTS и вектор), каждый MUST
//!   отдельно (FTS точно и trigram), чтение по id из запроса; списки подзапросов сливает
//!   взвешенный RRF ([`super::rank`], веса [`W_PROMPT`] … [`W_IDS`]) **[решение исполнителя
//!   M8.4]**. Символы карты кода решения — отдельно (строка «Код» справки).
//! - Вложения в кандидаты не входят (вид поиска — заметки и записи) **[решение исполнителя
//!   M8.4]**.
//! - **Маска секретов** — у всего, что уходит модели и агенту (заголовок, фрагмент, текст):
//!   [`crate::api::agent_view::mask`] для любого принципала (как подсказки `/recall`), метки вида
//!   правки `‹secret-T-N›` — общей `‹secret›` (справка — не текст для правки).
//! - **Выданное сессии** ([`ApiTools::mark_seen`]) — лист фрагмента (`part =
//!   chunk_id`, как отмечает поиск) или цель целиком (`part = ''`, полный `/read`).

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::time::Instant;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{Db, EntryKind, SeenKey, SeenTarget, WHOLE_TARGET};

use super::idents::Idents;
use super::keys::{self, Key};
use super::{Evidence, Loc, Origin, cert_short};
use crate::app::AppState;
use crate::auth::Principal;
use crate::check::Accounting;

/// Фрагментов поиска затравки.
pub const SEED_TOP_K: usize = 20;
/// Фрагментов подзапроса MUST.
pub const MUST_TOP_K: usize = 6;
/// Подзапросов MUST — не больше.
pub const MUST_QUERIES: usize = 3;
/// Веса списков подзапросов во взвешенном RRF: промпт целиком, первые ключи, каждый MUST, промпт
/// с реранком, чтение по id из запроса (MUST и id — точные совпадения, весомее).
pub const W_PROMPT: f64 = 1.0;
pub const W_KEYS: f64 = 1.0;
pub const W_MUST: f64 = 1.5;
pub const W_RERANK: f64 = 1.0;
pub const W_IDS: f64 = 2.0;
/// Токенов текста записи, прочитанной по id из запроса, — не больше.
pub const READ_TOKENS: usize = 700;
/// Символов карты на имя.
pub const SYMBOLS_MAX: usize = 5;
/// Бюджет текста ответа поиска фрагментов, токенов (20 листов до ~600 токенов без усечения).
const SEARCH_BUDGET: usize = 16_000;
/// Виды целей поиска (заметки и записи; без вложений и папок).
pub const SEARCH_KINDS: [&str; 5] = ["note", "insight", "changelog", "term", "task"];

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

/// Поиск и чтение от имени запроса (см. модуль).
pub struct ApiTools {
    pub st: AppState,
    pub p: Principal,
    /// Заголовки запроса без `X-Zam-Session` (решение тела — уже в `solution`).
    pub headers: HeaderMap,
    pub solution: Option<String>,
    pub targets: Vec<TargetLite>,
    /// Карта кода решения запроса: база владельца и GUID.
    pub code: Option<(Db, String)>,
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

    /// Фрагмент из элемента поиска `mode=chunks` (`format: json`); вложения, папки и отчёты —
    /// мимо.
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
        e.text = it["text"]
            .as_str()
            .map(masked)
            .filter(|t| !t.trim().is_empty());
        e.tokens = it["tokens"].as_u64().unwrap_or(0) as usize;
        e.chunk_ids = it["chunk_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect();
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

    /// Внутренний `POST /search {mode: chunks}` — фрагменты с текстом и признак «реранк
    /// сработал» (у элементов есть `rerank_score`). Срок `until` передаётся поиску: векторы ждутся
    /// не дольше остатка за вычетом запаса, медленный векторный канал не съедает выдачу FTS.
    pub async fn search_chunks(
        &self,
        query: &str,
        rerank: bool,
        top_k: usize,
        origin: Origin,
        until: Instant,
    ) -> (Vec<Evidence>, bool) {
        let query: String = query
            .chars()
            .take(zam_store::search::QUERY_MAX_CHARS)
            .collect();
        if query.trim().is_empty() {
            return (Vec::new(), false);
        }
        let body = json!({
            "query": query,
            "scope": {"solution": self.solution, "include_knowledge": true, "include_rules": true},
            "filters": {"kinds": SEARCH_KINDS},
            "mode": "chunks",
            "top_k": top_k,
            "budget_tokens": SEARCH_BUDGET,
            "rerank": if rerank { "on" } else { "off" },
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
            Some(until),
        );
        let Ok(r) = tokio::time::timeout_at(until, fut).await else {
            return (Vec::new(), false);
        };
        let Some(v) = json_of(r).await else {
            return (Vec::new(), false);
        };
        let items = v["items"].as_array().cloned().unwrap_or_default();
        let reranked = items.iter().any(|it| it.get("rerank_score").is_some());
        let evs = items
            .iter()
            .filter_map(|it| self.card(it, origin))
            .collect();
        (evs, reranked)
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

    /// Записи и заметки по ссылкам из запроса (`POST /read`, текст до [`READ_TOKENS`]).
    async fn read_ids(&self, ids: &[String], until: Instant) -> Vec<Evidence> {
        if ids.is_empty() {
            return Vec::new();
        }
        let list: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id": id, "max_tokens": READ_TOKENS}))
            .collect();
        let body = json!({
            "items": list,
            "format": "json",
            "budget_tokens": READ_TOKENS * ids.len(),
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
        let mut out = Vec::new();
        for it in v["items"].as_array().into_iter().flatten() {
            if let Some(e) = self.read_evidence(it).await {
                out.push(e);
            }
        }
        out
    }

    /// Фрагмент из элемента чтения (текст целиком): заголовок, вид, место.
    async fn read_evidence(&self, it: &Value) -> Option<Evidence> {
        if it.get("error").is_some() {
            return None;
        }
        let reference = it["ref"].as_str()?;
        let kind = it["kind"].as_str().unwrap_or("note");
        let title = match (it["title"].as_str(), it["path"].as_str()) {
            (Some(t), _) => t.to_string(),
            (None, Some(p)) => p.to_string(),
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
        let text = it["text"].as_str().or_else(|| it["content"].as_str())?;
        let mut e = Evidence::new(
            reference,
            if kind == "node" { "note" } else { kind },
            masked(&title),
        );
        e.cert = it["certainty"].as_str().and_then(cert_short);
        e.tokens = it["tokens"].as_u64().unwrap_or(0) as usize;
        e.text = Some(masked(text)).filter(|t| !t.trim().is_empty());
        e.origin = Origin::Exact;
        e.loc = self
            .locate(tref)
            .await
            .map(|(target, rev)| Loc { target, tref, rev });
        e.text.is_some().then_some(e)
    }

    /// Символы карты кода по именам и путям — фрагменты `code` (текст — строка карты).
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

    /// Ключи запроса с весами (модуль [`super::keys`]): IDF — по словарю FTS5 всех баз области
    /// (числа листов складываются), усиление — термин словаря в запросе или символ карты.
    pub async fn keys(
        &self,
        prompt: &str,
        idents: &Idents,
        symbols: &[String],
        until: Instant,
    ) -> Vec<Key> {
        let cands = keys::candidates(prompt, idents);
        if cands.is_empty() {
            return Vec::new();
        }
        let terms: Vec<zam_store::search::DfTerm> = cands.iter().map(Key::df_term).collect();
        let mut n = 0u64;
        let mut df = vec![0u64; cands.len()];
        let mut glossary: HashSet<String> = HashSet::new();
        for t in &self.targets {
            let stats = zam_store::search::term_doc_freq(&t.db, terms.clone());
            let Ok(Ok((tn, tdf))) = tokio::time::timeout_at(until, stats).await else {
                continue;
            };
            n += tn;
            for (d, x) in df.iter_mut().zip(tdf) {
                *d += x;
            }
            if let Ok(Ok(idx)) = tokio::time::timeout_at(until, self.st.glossary.index(&t.db)).await
            {
                for g in idx.find_in_text(prompt, &t.spaces) {
                    for name in std::iter::once(&g.title).chain(&g.aliases) {
                        for w in name.split(|c: char| !c.is_alphanumeric()) {
                            let w = zam_search::recall::norm_word(w);
                            if w.chars().count() >= 3 {
                                glossary.insert(zam_search::recall::stem(&w));
                            }
                        }
                    }
                }
            }
        }
        let symbols: Vec<String> = symbols.iter().map(|s| s.to_lowercase()).collect();
        keys::weigh(cands, n, &df, |k| {
            k.stems.iter().any(|s| glossary.contains(s))
                || symbols.iter().any(|s| s.ends_with(&k.text.to_lowercase()))
        })
    }

    /// Затравка без модели (см. модуль): ключи, подзапросы и кандидаты. `until` — её срок,
    /// `rerank_until` — срок поиска с реранком (не позже `until`).
    pub async fn seed(
        &self,
        prompt: &str,
        idents: &Idents,
        until: Instant,
        rerank_until: Instant,
    ) -> Seed {
        let head: String = prompt
            .chars()
            .take(zam_store::search::QUERY_MAX_CHARS)
            .collect();
        // 1) запрос целиком (гибрид), он же с реранком, чтения по id, символы карты — сразу
        let plain = self.search_chunks(&head, false, SEED_TOP_K, Origin::Search, until);
        let ranked = async {
            let s = self.search_chunks(&head, true, SEED_TOP_K, Origin::Search, until);
            tokio::time::timeout_at(rerank_until.min(until), s)
                .await
                .ok()
                .filter(|(_, reranked)| *reranked)
                .map(|(evs, _)| evs)
        };
        let by_id = self.read_ids(&idents.ids, until);
        let names = idents.symbol_names(prompt);
        let code = self.symbols(&names, &idents.paths, until);
        // 2) ключи (IDF по словарю FTS) — для подзапросов ключей и MUST
        let keyed = async {
            let code = code.await;
            let symbols: Vec<String> = code.iter().map(|e| e.id.clone()).collect();
            let keys = self.keys(prompt, idents, &symbols, until).await;
            let top = keys::top_query(&keys);
            let top_search = async {
                if top.trim().is_empty() || top == head {
                    Vec::new()
                } else {
                    self.search_chunks(&top, false, SEED_TOP_K, Origin::Search, until)
                        .await
                        .0
                }
            };
            let musts: Vec<String> = keys
                .iter()
                .filter(|k| k.must)
                .take(MUST_QUERIES)
                .map(|k| k.text.clone())
                .collect();
            let must_search = futures_util::future::join_all(
                musts
                    .iter()
                    .map(|q| self.search_chunks(q, false, MUST_TOP_K, Origin::Exact, until)),
            );
            let (top_list, must_lists) = tokio::join!(top_search, must_search);
            (keys, code, top_list, must_lists)
        };
        let ((plain, _), ranked, by_id, (keys, code, top_list, must_lists)) =
            tokio::join!(plain, ranked, by_id, keyed);
        let mut seed = Seed {
            keys,
            code,
            ..Seed::default()
        };
        seed.add_list("ids", W_IDS, by_id);
        seed.add_list("prompt", W_PROMPT, plain);
        seed.add_list("keys", W_KEYS, top_list);
        for (evs, _) in must_lists {
            seed.add_list("must", W_MUST, evs);
        }
        if let Some(r) = ranked {
            seed.add_list("rerank", W_RERANK, r);
        }
        seed
    }

    /// Отметка «уже выдано этой сессии» (`seen`): лист фрагмента (`part = chunk_id`) или цель
    /// целиком (`part = ''`).
    pub async fn mark_seen(&self, evs: &mut [Evidence]) {
        let Some(s) = &self.session else {
            return;
        };
        let mut keys: Vec<(usize, SeenKey)> = Vec::new();
        for (i, e) in evs.iter().enumerate() {
            let Some(loc) = e.loc else {
                continue;
            };
            let owner = self.targets[loc.target].owner;
            let parts =
                std::iter::once(WHOLE_TARGET.to_string()).chain(e.chunk_ids.iter().cloned());
            for part in parts {
                keys.push((
                    i,
                    SeenKey {
                        owner_id: owner,
                        target: SeenTarget::Ref(loc.tref),
                        part,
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

/// Итог затравки: кандидаты без повторов, списки подзапросов (имя, вес, номера кандидатов по
/// рангу), ключи запроса, символы карты кода.
#[derive(Debug, Clone, Default)]
pub struct Seed {
    pub cands: Vec<Evidence>,
    pub lists: Vec<(&'static str, f64, Vec<usize>)>,
    pub keys: Vec<Key>,
    pub code: Vec<Evidence>,
}

impl Seed {
    /// Список подзапроса: фрагменты — в кандидаты (повтор — тот же номер), номера — в список.
    pub fn add_list(&mut self, name: &'static str, weight: f64, evs: Vec<Evidence>) {
        let mut ranks: Vec<usize> = Vec::new();
        for e in evs {
            let k = e.key();
            let i = match self.cands.iter().position(|c| c.key() == k) {
                Some(i) => i,
                None => {
                    self.cands.push(e);
                    self.cands.len() - 1
                }
            };
            if !ranks.contains(&i) {
                ranks.push(i);
            }
        }
        if !ranks.is_empty() {
            self.lists.push((name, weight, ranks));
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
        assert_eq!(entry_ref("insight", "X"), "i:X");
        assert_eq!(entry_ref("bogus", "X"), "e:X");
    }
}
