//! Очистка истории в процессе сервера (M8.2 §2, задача B): «Администрирование → Очистка».
//!
//! - Запрос ([`PurgeRequest`]): пользователь (один или все), виды, одно условие («старше даты» или
//!   «оставить N последних»). Аудит — всегда системная база целиком.
//! - [`preview`] — числа по видам и пользователям без изменений ([`zam_store::purge_preview`],
//!   [`zam_store::purge_audit_preview`]): те же условия, что у удаления.
//! - Удаление идёт **заданием в процессе сервера** ([`PurgeRunner`]): одна очистка за раз, ответ
//!   `POST` сразу (202), итог — опросом `GET /admin/purge`, как у «Копий» (M7 §5.6):
//!   **[решение исполнителя M8.2]** очистка большой базы на HDD идёт минутами (пачки по
//!   [`zam_store::PURGE_BATCH_ROWS`] строк, писатель базы между ними свободен), а запрос, который
//!   ждёт её конца, обрывается прокси и браузером; обрыв соединения задание не останавливает.
//! - База пользователя, которая не открылась или не очистилась, — строка `{user, login, error}`,
//!   остальные пользователи обрабатываются; итог `ok: false`.
//! - Аудит `admin.purge {user, kinds, before, keep_last, ok, error, totals, users, ms}` — после
//!   конца очистки (строки `admin.purge` очистка аудита не удаляет). Задание, оборванное
//!   остановкой сервера, строки не пишет: удалённое к этому моменту удалено (каждая пачка —
//!   своя транзакция), повтор очистки доделает остальное.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Map, Value, json};
use zam_core::Id;
use zam_store::time::{fmt_ts, ser_ts};
use zam_store::{BlobStore, PurgeCond, PurgeCounts, PurgeKind, User};

use crate::app::AppState;
use crate::error::ApiError;

/// Что очищать.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeRequest {
    /// Одна база или все (`None`, включая служебную базу Team).
    pub user: Option<Id>,
    /// Виды без повторов, в порядке выполнения.
    pub kinds: Vec<PurgeKind>,
    pub cond: PurgeCond,
}

impl PurgeRequest {
    /// Поля запроса в ответе и аудите.
    pub fn to_json(&self) -> Value {
        let (before, keep_last) = match self.cond {
            PurgeCond::Before(t) => (Some(fmt_ts(t)), None),
            PurgeCond::KeepLast(n) => (None, Some(n)),
        };
        json!({
            "user": self.user,
            "kinds": self.kinds.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
            "before": before,
            "keep_last": keep_last,
        })
    }

    fn user_kinds(&self) -> Vec<PurgeKind> {
        self.kinds
            .iter()
            .copied()
            .filter(|k| *k != PurgeKind::Audit)
            .collect()
    }

    fn audit(&self) -> bool {
        self.kinds.contains(&PurgeKind::Audit)
    }
}

/// Строка пользователя в итоге.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub user: Id,
    pub login: String,
    pub counts: PurgeCounts,
    /// База не открылась или очистка прервалась (у удаления — после части пачек).
    pub error: Option<String>,
}

/// Числа очистки или предпросмотра.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub users: Vec<UserRow>,
    /// Строк аудита (`None` — вид не выбран).
    pub audit: Option<u64>,
    /// Ошибка аудита.
    pub audit_error: Option<String>,
}

impl PurgeReport {
    /// Нет ни одной ошибки.
    pub fn ok(&self) -> bool {
        self.audit_error.is_none() && self.users.iter().all(|u| u.error.is_none())
    }

    /// Первая ошибка (для строки итога).
    pub fn first_error(&self) -> Option<String> {
        self.users
            .iter()
            .find_map(|u| u.error.as_ref().map(|e| format!("{}: {e}", u.login)))
            .or_else(|| self.audit_error.as_ref().map(|e| format!("аудит: {e}")))
    }

    /// Ответ: числа выбранных видов — итог (`totals`), по пользователям (`users[].counts` и
    /// подробно `users[].detail`) и системной базы (`system.audit`).
    pub fn to_json(&self, req: &PurgeRequest) -> Value {
        let mut total = PurgeCounts::default();
        for u in &self.users {
            total.add(&u.counts);
        }
        let pick = |c: &PurgeCounts| -> Map<String, Value> {
            req.kinds
                .iter()
                .filter(|k| **k != PurgeKind::Audit)
                .map(|k| (k.as_str().to_string(), json!(c.of(*k))))
                .collect()
        };
        let mut totals = pick(&total);
        if let Some(a) = self.audit {
            totals.insert(PurgeKind::Audit.as_str().into(), json!(a));
        }
        let users: Vec<Value> = self
            .users
            .iter()
            .map(|u| {
                json!({
                    "user": u.user,
                    "login": u.login,
                    "counts": pick(&u.counts),
                    "detail": u.counts,
                    "error": u.error,
                })
            })
            .collect();
        let system = if req.audit() {
            json!({"audit": self.audit, "error": self.audit_error})
        } else {
            Value::Null
        };
        let mut out = req.to_json();
        let o = out.as_object_mut().expect("объект");
        o.insert("totals".into(), Value::Object(totals));
        o.insert("users".into(), json!(users));
        o.insert("system".into(), system);
        out
    }
}

/// Базы области запроса, включая Team при очистке всех баз.
async fn users_of(st: &AppState, req: &PurgeRequest) -> Result<Vec<User>, ApiError> {
    Ok(match req.user {
        Some(id) => vec![st.system.get_user(id).await?.ok_or(ApiError::NotFound)?],
        None => st.system.list_bases().await?,
    })
}

/// Предпросмотр: числа по видам и пользователям, база не меняется.
pub async fn preview(st: &AppState, req: &PurgeRequest) -> Result<PurgeReport, ApiError> {
    let kinds = req.user_kinds();
    let mut rep = PurgeReport::default();
    if !kinds.is_empty() {
        for u in users_of(st, req).await? {
            let r = match st.users.get(u.id).await {
                Ok(db) => zam_store::purge_preview(&db, u.id, &kinds, req.cond).await,
                Err(e) => Err(e),
            };
            rep.users.push(match r {
                Ok(counts) => UserRow {
                    user: u.id,
                    login: u.name,
                    counts,
                    error: None,
                },
                Err(e) => {
                    tracing::warn!(user = %u.id, error = %e, "очистка: предпросмотр базы не прочитан");
                    UserRow {
                        user: u.id,
                        login: u.name,
                        counts: PurgeCounts::default(),
                        error: Some(e.to_string()),
                    }
                }
            });
        }
    } else if let Some(id) = req.user {
        // только аудит: пользователь всё равно должен существовать
        st.system.get_user(id).await?.ok_or(ApiError::NotFound)?;
    }
    if req.audit() {
        match zam_store::purge_audit_preview(&st.system, req.cond).await {
            Ok(n) => rep.audit = Some(n),
            Err(e) => {
                rep.audit = Some(0);
                rep.audit_error = Some(e.to_string());
            }
        }
    }
    Ok(rep)
}

/// Очистка (в задании [`PurgeRunner`]): пользователи по очереди, затем аудит; `progress` — сумма
/// удалённого. Ошибка одного пользователя не останавливает остальных.
pub async fn run(st: &AppState, req: &PurgeRequest, progress: &AtomicU64) -> PurgeReport {
    let kinds = req.user_kinds();
    let mut rep = PurgeReport::default();
    if !kinds.is_empty() {
        let users = match users_of(st, req).await {
            Ok(u) => u,
            Err(e) => {
                rep.audit_error = Some(format!("список пользователей: {e}"));
                return rep;
            }
        };
        for u in users {
            let mut counts = PurgeCounts::default();
            let blobs = BlobStore::new(&st.data_dir.blobs_dir(), u.id);
            let r = match st.users.get(u.id).await {
                Ok(db) => {
                    zam_store::purge(&db, u.id, &kinds, req.cond, &blobs, &mut counts, progress)
                        .await
                }
                Err(e) => Err(e),
            };
            let error = r.err().map(|e| {
                tracing::warn!(user = %u.id, error = %e, "очистка: база пользователя очищена не полностью");
                e.to_string()
            });
            rep.users.push(UserRow {
                user: u.id,
                login: u.name,
                counts,
                error,
            });
        }
    }
    if req.audit() {
        match zam_store::purge_audit(&st.system, req.cond, progress).await {
            Ok(n) => rep.audit = Some(n),
            Err(e) => {
                rep.audit = Some(0);
                rep.audit_error = Some(e.to_string());
            }
        }
    }
    rep
}

// ---------- задание ----------

/// Идущая очистка.
#[derive(Debug, Clone, Serialize)]
pub struct Running {
    #[serde(serialize_with = "ser_ts")]
    pub started_at: Timestamp,
    /// Запрос ([`PurgeRequest::to_json`]).
    pub request: Value,
    /// Удалено к этому моменту: строки версий и счётчиков, объекты корзины, строки аудита.
    pub done: u64,
}

/// Последний итог очистки (с запуска сервера).
#[derive(Debug, Clone, Serialize)]
pub struct LastRun {
    #[serde(serialize_with = "ser_ts")]
    pub started_at: Timestamp,
    #[serde(serialize_with = "ser_ts")]
    pub finished_at: Timestamp,
    pub ok: bool,
    pub error: Option<String>,
    pub ms: u64,
    /// Итог ([`PurgeReport::to_json`], `dry_run: false`).
    pub result: Value,
}

#[derive(Debug, Default)]
struct Inner {
    running: Option<(Timestamp, Value, Arc<AtomicU64>)>,
    last: Option<LastRun>,
}

/// Замок и состояние очистки; дёшево клонируется.
#[derive(Debug, Clone, Default)]
pub struct PurgeRunner {
    inner: Arc<Mutex<Inner>>,
}

/// Замок очистки взят; снимается итогом [`PurgeGuard::finish`] или уничтожением (паника
/// задания): итог тогда — «прервана».
#[derive(Debug)]
pub struct PurgeGuard {
    inner: Arc<Mutex<Inner>>,
    started_at: Timestamp,
    progress: Arc<AtomicU64>,
    done: bool,
}

impl PurgeRunner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Берёт замок: свободен — [`PurgeGuard`], занят — идущая очистка.
    pub fn try_start(&self, request: Value) -> Result<PurgeGuard, Running> {
        let mut g = self.lock();
        if let Some((t, r, p)) = &g.running {
            return Err(Running {
                started_at: *t,
                request: r.clone(),
                done: p.load(Ordering::Relaxed),
            });
        }
        let started_at = zam_store::time::now();
        let progress = Arc::new(AtomicU64::new(0));
        g.running = Some((started_at, request, progress.clone()));
        Ok(PurgeGuard {
            inner: self.inner.clone(),
            started_at,
            progress,
            done: false,
        })
    }

    /// Идущая очистка и последний итог (снимок под мьютексом).
    pub fn state(&self) -> (Option<Running>, Option<LastRun>) {
        let g = self.lock();
        let running = g.running.as_ref().map(|(t, r, p)| Running {
            started_at: *t,
            request: r.clone(),
            done: p.load(Ordering::Relaxed),
        });
        (running, g.last.clone())
    }
}

impl PurgeGuard {
    pub fn started_at(&self) -> Timestamp {
        self.started_at
    }

    pub fn progress(&self) -> &AtomicU64 {
        &self.progress
    }

    /// Итог: замок снят, `last` — этот итог.
    pub fn finish(mut self, last: LastRun) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.running = None;
        g.last = Some(last);
        self.done = true;
    }
}

impl Drop for PurgeGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let request = g.running.take().map(|(_, r, _)| r).unwrap_or(Value::Null);
        g.last = Some(LastRun {
            started_at: self.started_at,
            finished_at: zam_store::time::now(),
            ok: false,
            error: Some("очистка прервана".into()),
            ms: 0,
            result: request,
        });
    }
}

/// Задание очистки: [`run`], итог в [`PurgeRunner`], аудит `admin.purge`.
pub async fn run_job(st: AppState, guard: PurgeGuard, req: PurgeRequest, ip: String) {
    let t0 = Instant::now();
    let rep = run(&st, &req, guard.progress()).await;
    let ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut result = rep.to_json(&req);
    result["dry_run"] = json!(false);
    let (ok, error) = (rep.ok(), rep.first_error());
    tracing::info!(ok, ms, "очистка истории: {}", result["totals"]);
    let mut details = result.clone();
    details["ok"] = json!(ok);
    details["error"] = json!(error);
    details["ms"] = json!(ms);
    // строки пользователей в аудите — без подробностей по таблицам
    if let Some(users) = details["users"].as_array_mut() {
        for u in users {
            if let Some(o) = u.as_object_mut() {
                o.remove("detail");
            }
        }
    }
    let target = req.user.map(|u| u.to_string());
    if let Err(e) = st
        .system
        .audit(
            "admin",
            req.user,
            zam_store::PURGE_AUDIT_ACTION,
            target.as_deref(),
            Some(&ip),
            details,
        )
        .await
    {
        tracing::warn!(error = %e, "очистка истории: аудит не записан");
    }
    let started_at = guard.started_at();
    guard.finish(LastRun {
        started_at,
        finished_at: zam_store::time::now(),
        ok,
        error,
        ms,
        result,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Одна очистка за раз: второй запуск видит идущую; итог снимает замок; уничтоженный без
    /// итога замок (паника задания) — итог «прервана».
    #[test]
    fn runner_one_at_a_time() {
        let r = PurgeRunner::default();
        let g = r.try_start(json!({"kinds": ["trash"]})).unwrap();
        g.progress().fetch_add(7, Ordering::Relaxed);
        let busy = r.try_start(json!({})).unwrap_err();
        assert_eq!(
            (busy.request["kinds"][0].as_str(), busy.done),
            (Some("trash"), 7)
        );
        let (running, last) = r.state();
        assert!(running.is_some() && last.is_none());
        let t = g.started_at();
        g.finish(LastRun {
            started_at: t,
            finished_at: t,
            ok: true,
            error: None,
            ms: 1,
            result: json!({}),
        });
        let (running, last) = r.state();
        assert!(running.is_none());
        assert!(last.unwrap().ok);
        drop(r.try_start(json!({"kinds": ["audit"]})).unwrap());
        let (running, last) = r.state();
        assert!(running.is_none());
        let last = last.unwrap();
        assert!(!last.ok);
        assert_eq!(last.result["kinds"][0], "audit");
    }
}
