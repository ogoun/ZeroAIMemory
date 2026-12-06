//! M8.10 §4.2 «показ по факту доставки» (`recall_defer_ack`): `post_tool` с `defer: true` — без
//! `session_seen` и `usage` при выдаче, токен `defer_seen`; `ack` следующего `/recall` сессии —
//! отметки и `usage(recall_shown)` до отбора подсказок `prompt`; токен другой сессии и плохой
//! токен — пропуск с WARN, ответ не портится; больше 32 подтверждений — последние 32 (Ruling
//! F17); старый клиент без `defer` — отметки при выдаче, как раньше. Раунд правок 1 (review T8):
//! поддельный токен не засчитывается, цель вне области запроса отбрасывается, повтор того же
//! токена засчитывается один раз. WARN — subscriber потока теста (`#[tokio::test]` —
//! однопоточный рантайм).
mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::api::{Api, Resp, api};
use serde_json::{Value, json};
use tracing_subscriber::fmt::MakeWriter;
use zam_core::{Id, TargetKind, TargetRef};
use zam_server::api::recall::defer_ack;
use zam_store::{RECALL_PART, SeenKey, SeenTarget};

const RECALL: &str = "/api/v1/recall";
const ERR: &str = "quasar failed at 0x1F";

/// Буфер журнала сервера.
#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buf {
    type Writer = Buf;
    fn make_writer(&'a self) -> Buf {
        self.clone()
    }
}

impl Buf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// WARN и выше — в буфер, пока жив страж (поток теста).
fn capture() -> (Buf, tracing::subscriber::DefaultGuard) {
    let buf = Buf::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .finish();
    (buf, tracing::subscriber::set_default(sub))
}

async fn server(name: &str) -> Api {
    api(&format!("defer-ack-{name}"), |c| {
        c.recall.timeout_ms = 30_000
    })
    .await
}

async fn recall(a: &Api, tok: &str, session: Option<&str>, body: Value) -> Resp {
    let h: Vec<(&str, &str)> = session.map(|s| ("x-zam-session", s)).into_iter().collect();
    a.tok_h(tok, Method::POST, RECALL, Some(body), &h).await
}

async fn ok(a: &Api, tok: &str, session: Option<&str>, body: Value) -> Value {
    let r = recall(a, tok, session, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

fn ids(j: &Value) -> Vec<String> {
    j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// Пользователь и его insight с `error_regex` в Knowledge: (id пользователя, токен, ссылка
/// `i:<id>`, id записи).
async fn quasar(a: &Api) -> (String, String, String, String) {
    let (uid, tok) = a.new_user("Анна").await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({"kind": "insight", "title": "Квазар коварен",
                        "body": "Квазар светит ярко.", "data": {"kind": "gotcha"},
                        "triggers": [{"type": "error_regex", "pattern": "quasar failed"}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let id = r.json()["id"].as_str().unwrap().to_string();
    (uid, tok, format!("i:{id}"), id)
}

fn post_tool(defer: bool) -> Value {
    let mut b = json!({"event": "post_tool", "tool": "Bash", "error": ERR});
    if defer {
        b["defer"] = json!(true);
    }
    b
}

fn prompt(ack: &[String]) -> Value {
    json!({"event": "prompt", "prompt": "квазар", "ack": ack})
}

/// Токен `defer_seen` выдачи `post_tool` с `defer` в сессии `s`.
async fn token(a: &Api, tok: &str, s: &str, me: &str) -> String {
    let j = ok(a, tok, Some(s), post_tool(true)).await;
    assert_eq!(ids(&j), [me], "{j}");
    j["defer_seen"]
        .as_str()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| panic!("нет defer_seen: {j}"))
        .to_string()
}

/// Показов записи `id` в `usage` базы пользователя `owner`.
async fn shown(a: &Api, owner: &str, id: &str) -> i64 {
    let db = a.st.users.get(owner.parse::<Id>().unwrap()).await.unwrap();
    zam_store::usage_counts(
        &db,
        TargetRef {
            kind: TargetKind::Entry,
            id: id.parse().unwrap(),
        },
    )
    .await
    .unwrap()
    .shown
}

/// Строки `usage(recall_shown)` базы пользователя: (пользователь, сессия, источник).
async fn usage_rows(a: &Api, owner: &str) -> Vec<(String, Option<String>, String)> {
    let db = a.st.users.get(owner.parse::<Id>().unwrap()).await.unwrap();
    db.read(|c| {
        let mut st = c.prepare(
            "SELECT user_id, session_id, source FROM usage WHERE event = 'recall_shown'
             ORDER BY id",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
    .unwrap()
}

/// `defer: true` без подтверждения — показ не отмечен: ни `usage`, ни `session_seen`
/// (следующий `prompt` сессии выдаёт ту же подсказку); без сессии — токена нет, учёт при выдаче.
#[tokio::test]
async fn defer_without_ack_not_marked() {
    let a = server("no-ack").await;
    let (uid, tok, me, id) = quasar(&a).await;
    token(&a, &tok, "s1", &me).await;
    assert_eq!(shown(&a, &uid, &id).await, 0);
    assert!(usage_rows(&a, &uid).await.is_empty());
    let j = ok(&a, &tok, Some("s1"), prompt(&[])).await;
    assert!(ids(&j).contains(&me), "не отмечено — выдаётся снова: {j}");
    assert_eq!(shown(&a, &uid, &id).await, 1, "показ prompt");
    // без сессии подтверждать некому — токена нет, `usage` при выдаче, как раньше
    let j = ok(&a, &tok, None, post_tool(true)).await;
    assert_eq!(ids(&j), [me.as_str()], "{j}");
    assert!(j.get("defer_seen").is_none(), "{j}");
    assert_eq!(shown(&a, &uid, &id).await, 2);
}

/// `ack` — отметка показа в сессии токена и `usage(recall_shown, post_tool)` с сессией.
#[tokio::test]
async fn ack_marks_seen_and_usage() {
    let a = server("marks").await;
    let (uid, tok, me, id) = quasar(&a).await;
    let t = token(&a, &tok, "s1", &me).await;
    // подтверждение — с любым событием (здесь запрос без предметных слов: тишина)
    let j = ok(
        &a,
        &tok,
        Some("s1"),
        json!({"event": "prompt", "prompt": "продолжай", "ack": [t]}),
    )
    .await;
    assert_eq!(j["text"], "", "{j}");
    assert_eq!(shown(&a, &uid, &id).await, 1);
    assert_eq!(
        usage_rows(&a, &uid).await,
        [(uid.clone(), Some("s1".into()), "post_tool".into())]
    );
    // отмечено в сессии: `prompt` не повторяет
    let j = ok(&a, &tok, Some("s1"), prompt(&[])).await;
    assert!(!ids(&j).contains(&me), "{j}");
}

/// Токен другой сессии — пропуск с WARN: ответ 200, ни отметки в чужой и своей сессии, ни
/// `usage`.
#[tokio::test]
async fn ack_foreign_session_skipped_warn() {
    let (buf, _g) = capture();
    let a = server("foreign").await;
    let (uid, tok, me, id) = quasar(&a).await;
    let t = token(&a, &tok, "s1", &me).await;
    let j = ok(
        &a,
        &tok,
        Some("s2"),
        json!({"event": "prompt", "prompt": "продолжай", "ack": [t]}),
    )
    .await;
    assert_eq!(j["text"], "", "{j}");
    assert!(
        buf.text().contains("подтверждение показа другой сессии"),
        "{}",
        buf.text()
    );
    assert_eq!(shown(&a, &uid, &id).await, 0);
    let j = ok(&a, &tok, Some("s1"), prompt(&[])).await;
    assert!(ids(&j).contains(&me), "s1 не отмечена: {j}");
}

/// Плохие токены пропускаются с WARN, хороший рядом с ними — действует, ответ не портится;
/// больше 32 подтверждений — берутся последние 32 (без 400, Ruling F17); `defer` вне
/// `post_tool` молча не действует.
#[tokio::test]
async fn bad_token_skipped_response_ok() {
    let (buf, _g) = capture();
    let a = server("bad").await;
    let (_, tok, me, _) = quasar(&a).await;
    let t1 = token(&a, &tok, "s1", &me).await;
    let garbage = |s: &str| s.to_string();
    let acks = vec![
        garbage(""),
        garbage("мусор"),
        garbage("e30"),
        garbage(&"A".repeat(9000)),
        t1,
    ];
    let j = ok(&a, &tok, Some("s1"), prompt(&acks)).await;
    assert!(!ids(&j).contains(&me), "хороший токен действует: {j}");
    assert!(
        buf.text().contains("подтверждение показа не разобрано"),
        "{}",
        buf.text()
    );
    // 33 подтверждения: первое (хороший токен s3) отброшено пределом — подсказка выдаётся
    let t3 = token(&a, &tok, "s3", &me).await;
    let mut acks = vec![t3];
    acks.extend((0..32).map(|i| format!("x{i}")));
    let j = ok(&a, &tok, Some("s3"), prompt(&acks)).await;
    assert!(ids(&j).contains(&me), "{j}");
    // `defer` у `prompt` — 200, без токена
    let mut b = prompt(&[]);
    b["defer"] = json!(true);
    let j = ok(&a, &tok, Some("s4"), b).await;
    assert!(j.get("defer_seen").is_none(), "{j}");
}

/// Подтверждение в том же запросе `prompt` действует до отбора: подсказка, выданная прежним
/// выводом, в ответ не входит.
#[tokio::test]
async fn ack_applied_before_prompt_selection() {
    let a = server("order").await;
    let (_, tok, me, _) = quasar(&a).await;
    let t = token(&a, &tok, "s1", &me).await;
    let j = ok(&a, &tok, Some("s1"), prompt(&[t])).await;
    assert!(!ids(&j).contains(&me), "{j}");
    assert!(!j["text"].as_str().unwrap().contains(&me), "{j}");
    // контроль: та же подсказка без подтверждения в другой сессии выдаётся
    let j = ok(&a, &tok, Some("s2"), prompt(&[])).await;
    assert!(ids(&j).contains(&me), "{j}");
}

/// Старый клиент (`defer` нет) — показ отмечается при выдаче, как раньше: `usage` сразу, токена
/// нет, следующий `prompt` сессии подсказку не повторяет.
#[tokio::test]
async fn old_client_without_defer_marked_as_before() {
    let a = server("old").await;
    let (uid, tok, me, id) = quasar(&a).await;
    let j = ok(&a, &tok, Some("s1"), post_tool(false)).await;
    assert_eq!(ids(&j), [me.as_str()], "{j}");
    assert!(j.get("defer_seen").is_none(), "{j}");
    assert_eq!(shown(&a, &uid, &id).await, 1);
    assert_eq!(
        usage_rows(&a, &uid).await,
        [(uid.clone(), Some("s1".into()), "post_tool".into())]
    );
    let j = ok(&a, &tok, Some("s1"), prompt(&[])).await;
    assert!(!ids(&j).contains(&me), "{j}");
}

/// Review T8 Important 1: поддельный токен не засчитывается — без подписи, с чужой подписью,
/// с данными, изменёнными после подписи (другой номер); WARN «подпись не сходится», `usage`
/// нет, следующий `prompt` выдаёт подсказку.
#[tokio::test]
async fn forged_token_not_counted() {
    let (buf, _g) = capture();
    let a = server("forged").await;
    let (uid, tok, me, id) = quasar(&a).await;
    let t = token(&a, &tok, "s1", &me).await;
    let (payload, sig) = t.split_once('.').expect("токен с подписью");
    let raw = URL_SAFE_NO_PAD.decode(payload).unwrap();
    let mut v: Value = serde_json::from_slice(&raw).unwrap();
    v["n"] = json!(format!("{:032x}", 1u128));
    let forged = vec![
        payload.to_string(),
        format!("{payload}.{}", "A".repeat(sig.len())),
        format!("{}.{sig}", URL_SAFE_NO_PAD.encode(v.to_string())),
    ];
    ok(
        &a,
        &tok,
        Some("s1"),
        json!({"event": "prompt", "prompt": "продолжай", "ack": forged}),
    )
    .await;
    let log = buf.text();
    assert!(log.contains("подпись не сходится"), "{log}");
    assert!(log.contains("токен без подписи"), "{log}");
    assert_eq!(shown(&a, &uid, &id).await, 0);
    assert!(usage_rows(&a, &uid).await.is_empty());
    let j = ok(&a, &tok, Some("s1"), prompt(&[])).await;
    assert!(ids(&j).contains(&me), "не засчитано — выдаётся снова: {j}");
}

/// Решение `G` пользователя (не в области запроса без `X-Zam-Solution`).
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e81";

/// Отметка показа записи `entry` базы `owner` (часть — подсказка целиком).
fn mark(owner: &str, entry: &str) -> (SeenKey, i64) {
    (
        SeenKey {
            owner_id: owner.parse().unwrap(),
            target: SeenTarget::Ref(TargetRef {
                kind: TargetKind::Entry,
                id: entry.parse().unwrap(),
            }),
            part: RECALL_PART.to_string(),
        },
        1,
    )
}

/// Review T8 Important 1: подписанный токен (ключ процесса общий с тестом — подделкой не
/// отличить) с целью вне области запроса — запись решения, которого нет в запросе, и
/// неизвестная запись: отметки пропущены с WARN, `usage` нет; цель в области (Knowledge) из того
/// же токена засчитана.
#[tokio::test]
async fn ack_outside_scope_dropped() {
    let (buf, _g) = capture();
    let a = server("scope").await;
    let (uid, tok, _, id) = quasar(&a).await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Другое"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = a
        .tok(
            &tok,
            Method::POST,
            &format!("/api/v1/spaces/{G}/entries"),
            Some(
                json!({"kind": "insight", "title": "Чужая ловушка", "body": "Вне области.",
                        "data": {"kind": "gotcha"}}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let other = r.json()["id"].as_str().unwrap().to_string();
    let unknown = Id::new().to_string();
    let t = defer_ack::encode(
        "s1",
        &[mark(&uid, &other), mark(&uid, &unknown), mark(&uid, &id)],
    );
    ok(
        &a,
        &tok,
        Some("s1"),
        json!({"event": "prompt", "prompt": "продолжай", "ack": [t]}),
    )
    .await;
    let log = buf.text();
    assert!(
        log.contains("пространство цели вне области запроса"),
        "{log}"
    );
    assert!(log.contains("цель не найдена в базе владельца"), "{log}");
    assert_eq!(shown(&a, &uid, &other).await, 0);
    assert_eq!(shown(&a, &uid, &id).await, 1);
    assert_eq!(
        usage_rows(&a, &uid).await,
        [(uid.clone(), Some("s1".into()), "post_tool".into())]
    );
}

/// Review T8 Minor 4: тот же токен, присланный повторно (ответ до хука не дошёл), засчитывается
/// один раз — одна строка `usage`, без WARN.
#[tokio::test]
async fn ack_repeat_counted_once() {
    let (buf, _g) = capture();
    let a = server("repeat").await;
    let (uid, tok, me, id) = quasar(&a).await;
    let t = token(&a, &tok, "s1", &me).await;
    for _ in 0..3 {
        ok(
            &a,
            &tok,
            Some("s1"),
            json!({"event": "prompt", "prompt": "продолжай", "ack": [t.clone()]}),
        )
        .await;
    }
    assert_eq!(shown(&a, &uid, &id).await, 1);
    assert_eq!(usage_rows(&a, &uid).await.len(), 1);
    assert!(
        !buf.text().contains("подтверждение показа"),
        "{}",
        buf.text()
    );
}
