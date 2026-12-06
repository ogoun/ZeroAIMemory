//! Показ по факту доставки (M8.10 §4.2, флаг `recall_defer_ack`).
//!
//! `POST /recall {event: "post_tool", defer: true}` — сервер не пишет `session_seen` и
//! `usage(recall_shown)` при выдаче, а отдаёт токен `defer_seen` ([`encode`]): сессию и отметки
//! показа. Хук Kimi Code хранит его в записи очереди отложенного вывода и, когда запись реально
//! ушла агенту, возвращает полем `ack` следующего `/recall` этой сессии (любое событие). Сервер
//! разбирает подтверждения ([`apply`]) до отбора подсказок и пишет отметки той же транзакцией,
//! что касание сессии.
//!
//! Токен — base64url без `=` от JSON `{"v":1,"s":"<сессия>","m":[{"o","k","t","p","r"}]}`:
//! владелец базы цели, вид цели (`node | entry | blob`), id цели (у блоба — sha256), часть,
//! ревизия; не больше [`MARKS_MAX`] отметок и [`TOKEN_MAX`] байт. Токен не подписан **[решение
//! исполнителя M8.10]**: поддельный меняет только показанное своей же сессии (её проверяет
//! [`apply`]) и `usage` в базах владельцев, к пространствам которых у пользователя запроса есть
//! доступ (цели запроса).
use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{
    SeenItem, SeenKey, SeenTarget, UsageEvent, UsageKind, UsageSource, mark_seen_with_tokens,
    record_usages,
};

use crate::api::search::targets::SearchTarget;
use crate::api::sessions::RequestSession;

/// Версия формата токена.
const VERSION: u32 = 1;
/// Отметок в токене, не больше (подсказок к ошибке — до `POST_TOOL_MAX`).
pub const MARKS_MAX: usize = 16;
/// Длина токена, байт.
pub const TOKEN_MAX: usize = 8 * 1024;
/// Подтверждений в одном запросе: больше — берутся последние (Ruling F17: без 400).
pub const ACK_MAX: usize = 32;
/// Длина части цели в отметке, символов.
const PART_MAX: usize = 256;

/// Отметка токена: владелец, вид и id цели, часть, ревизия.
#[derive(Debug, Serialize, Deserialize)]
struct Mark {
    o: String,
    k: String,
    t: String,
    p: String,
    r: i64,
}

#[derive(Serialize)]
struct TokenOut<'a> {
    v: u32,
    s: &'a str,
    m: &'a [Mark],
}

#[derive(Deserialize)]
struct TokenIn {
    v: u32,
    s: String,
    m: Vec<Mark>,
}

fn mark_of(key: &SeenKey, rev: i64) -> Mark {
    let (k, t) = match &key.target {
        SeenTarget::Ref(r) => (
            match r.kind {
                TargetKind::Node => "node",
                TargetKind::Entry => "entry",
                TargetKind::Attachment => "attachment",
            },
            r.id.to_string(),
        ),
        SeenTarget::Blob(sha) => ("blob", sha.clone()),
    };
    Mark {
        o: key.owner_id.to_string(),
        k: k.to_string(),
        t,
        p: key.part.clone(),
        r: rev,
    }
}

fn key_of(m: Mark) -> Result<(SeenKey, i64), String> {
    let owner: Id =
        m.o.parse()
            .map_err(|_| format!("владелец «{}» — не id", m.o))?;
    let id = || -> Result<Id, String> {
        m.t.parse().map_err(|_| format!("цель «{}» — не id", m.t))
    };
    let target = match m.k.as_str() {
        "node" => SeenTarget::Ref(TargetRef {
            kind: TargetKind::Node,
            id: id()?,
        }),
        "entry" => SeenTarget::Ref(TargetRef {
            kind: TargetKind::Entry,
            id: id()?,
        }),
        "blob"
            if m.t.len() == 64
                && m.t
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            SeenTarget::Blob(m.t.clone())
        }
        k => return Err(format!("вид цели «{k}»")),
    };
    if m.p.is_empty() || m.p.chars().count() > PART_MAX || m.p.chars().any(char::is_control) {
        return Err("часть цели".into());
    }
    Ok((
        SeenKey {
            owner_id: owner,
            target,
            part: m.p,
        },
        m.r,
    ))
}

/// Токен `defer_seen`: сессия и отметки `marks` (ключ показа, ревизия) — первые [`MARKS_MAX`];
/// токен длиннее [`TOKEN_MAX`] — без последних отметок, пока не уложится.
pub fn encode(session: &str, marks: &[(SeenKey, i64)]) -> String {
    let mut m: Vec<Mark> = marks
        .iter()
        .take(MARKS_MAX)
        .map(|(k, r)| mark_of(k, *r))
        .collect();
    loop {
        let json = serde_json::to_vec(&TokenOut {
            v: VERSION,
            s: session,
            m: &m,
        })
        .unwrap_or_default();
        let token = URL_SAFE_NO_PAD.encode(json);
        if token.len() <= TOKEN_MAX || m.is_empty() {
            return token;
        }
        m.pop();
    }
}

/// Разбор токена [`encode`]: сессия и отметки; не base64url, не JSON токена, чужая версия,
/// больше [`MARKS_MAX`] отметок или длиннее [`TOKEN_MAX`] — причина ошибкой.
pub fn decode(token: &str) -> Result<(String, Vec<(SeenKey, i64)>), String> {
    if token.len() > TOKEN_MAX {
        return Err(format!("токен длиннее {TOKEN_MAX} байт"));
    }
    let raw = URL_SAFE_NO_PAD
        .decode(token.trim())
        .map_err(|e| format!("не base64url: {e}"))?;
    let t: TokenIn = serde_json::from_slice(&raw).map_err(|e| format!("не токен показа: {e}"))?;
    if t.v != VERSION {
        return Err(format!("версия токена {}", t.v));
    }
    if t.m.len() > MARKS_MAX {
        return Err(format!("отметок больше {MARKS_MAX}"));
    }
    let marks = t.m.into_iter().map(key_of).collect::<Result<Vec<_>, _>>()?;
    Ok((t.s, marks))
}

/// Подтверждения показа `acks` (поле `ack` запроса; больше [`ACK_MAX`] — последние): токен
/// сессии запроса `s`, цели — в базах владельцев целей запроса `targets` → `session_seen` в
/// эпоху `s.touch.epoch` (той же транзакцией, что касание сессии) и `usage(recall_shown)` с
/// источником `post_tool` в базе цели от пользователя `user`. Плохой токен, токен чужой сессии,
/// отметка недоступной цели — WARN и пропуск; сбой записи — WARN (ответ `/recall` не портится).
pub async fn apply(s: &RequestSession, user: Id, targets: &[SearchTarget], acks: &[String]) {
    let acks = &acks[acks.len().saturating_sub(ACK_MAX)..];
    let mut items: Vec<SeenItem> = Vec::new();
    let mut usage: HashMap<usize, Vec<UsageEvent>> = HashMap::new();
    for (n, token) in acks.iter().enumerate() {
        let (session, marks) = match decode(token) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    ack = n,
                    "recall: подтверждение показа не разобрано — пропущено"
                );
                continue;
            }
        };
        if session != s.touch.id {
            tracing::warn!(
                ack = n,
                "recall: подтверждение показа другой сессии — пропущено"
            );
            continue;
        }
        for (key, rev) in marks {
            let Some(i) = targets.iter().position(|t| t.owner == key.owner_id) else {
                tracing::warn!(
                    ack = n,
                    owner = %key.owner_id,
                    "recall: цель подтверждения показа недоступна — отметка пропущена"
                );
                continue;
            };
            if let SeenTarget::Ref(r) = &key.target {
                usage.entry(i).or_default().push(UsageEvent {
                    user_id: user,
                    session_id: Some(s.touch.id.clone()),
                    target: *r,
                    event: UsageKind::RecallShown,
                    source: Some(UsageSource::PostTool),
                });
            }
            items.push(SeenItem { key, rev });
        }
    }
    if items.is_empty() {
        return;
    }
    if let Err(e) = mark_seen_with_tokens(&s.db, &s.touch, &items, &[]).await {
        tracing::warn!(error = %e, "recall: подтверждённый показ не отмечен в сессии");
    }
    for (i, events) in usage {
        if let Err(e) = record_usages(&targets[i].db, &events).await {
            tracing::warn!(error = %e, "recall: подтверждённые показы не записаны в usage");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: TargetKind) -> SeenKey {
        SeenKey {
            owner_id: Id::new(),
            target: SeenTarget::Ref(TargetRef {
                kind,
                id: Id::new(),
            }),
            part: zam_store::RECALL_PART.to_string(),
        }
    }

    /// Токен разбирается обратно в ту же сессию и те же отметки; base64url без `=`.
    #[test]
    fn roundtrip() {
        let marks = vec![
            (key(TargetKind::Entry), 3),
            (key(TargetKind::Node), 1),
            (
                SeenKey {
                    owner_id: Id::new(),
                    target: SeenTarget::Blob("ab".repeat(32)),
                    part: "page:1".into(),
                },
                7,
            ),
        ];
        let t = encode("s-1", &marks);
        assert!(
            !t.contains('=') && !t.contains('+') && !t.contains('/'),
            "{t}"
        );
        let (s, back) = decode(&t).unwrap();
        assert_eq!(s, "s-1");
        assert_eq!(back, marks);
    }

    /// Не больше 16 отметок и 8 КиБ: лишние отметки отбрасываются с конца.
    #[test]
    fn limits() {
        let marks: Vec<(SeenKey, i64)> = (0..20).map(|i| (key(TargetKind::Entry), i)).collect();
        let (_, back) = decode(&encode("s", &marks)).unwrap();
        assert_eq!(back.len(), MARKS_MAX);
        assert_eq!(back[..], marks[..MARKS_MAX]);
        // длинная часть: 16 отметок не влезают в 8 КиБ — токен короче предела, отметок меньше
        let long: Vec<(SeenKey, i64)> = (0..16)
            .map(|i| {
                let mut k = key(TargetKind::Entry);
                k.part = "ч".repeat(PART_MAX);
                (k, i)
            })
            .collect();
        let t = encode("s", &long);
        assert!(t.len() <= TOKEN_MAX, "{}", t.len());
        let (_, back) = decode(&t).unwrap();
        assert!(!back.is_empty() && back.len() < 16, "{}", back.len());
        assert_eq!(back[..], long[..back.len()]);
    }

    /// Плохой токен — ошибка с причиной, без паники.
    #[test]
    fn bad_tokens() {
        let b64 = |v: &serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let o = Id::new().to_string();
        for bad in [
            "".to_string(),
            "не base64".to_string(),
            "A".repeat(TOKEN_MAX + 1),
            URL_SAFE_NO_PAD.encode("[1,2]"),
            b64(&serde_json::json!({"v": 2, "s": "s", "m": []})),
            b64(&serde_json::json!({"v": 1, "s": "s", "m": [
                {"o": "x", "k": "entry", "t": o, "p": "recall", "r": 1}]})),
            b64(&serde_json::json!({"v": 1, "s": "s", "m": [
                {"o": o, "k": "attachment", "t": o, "p": "recall", "r": 1}]})),
            b64(&serde_json::json!({"v": 1, "s": "s", "m": [
                {"o": o, "k": "blob", "t": "AB", "p": "recall", "r": 1}]})),
            b64(&serde_json::json!({"v": 1, "s": "s", "m": [
                {"o": o, "k": "entry", "t": o, "p": "", "r": 1}]})),
        ] {
            assert!(decode(&bad).is_err(), "{bad}");
        }
        let many: Vec<serde_json::Value> = (0..17)
            .map(|_| serde_json::json!({"o": o, "k": "entry", "t": o, "p": "recall", "r": 1}))
            .collect();
        let t = b64(&serde_json::json!({"v": 1, "s": "s", "m": many}));
        assert!(decode(&t).unwrap_err().contains("16"));
    }
}
