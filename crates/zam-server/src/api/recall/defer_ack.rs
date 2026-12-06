//! Показ по факту доставки (M8.10 §4.2, флаг `recall_defer_ack`).
//!
//! `POST /recall {event: "post_tool", defer: true}` — сервер не пишет `session_seen` и
//! `usage(recall_shown)` при выдаче, а отдаёт токен `defer_seen` ([`encode`]): сессию и отметки
//! показа. Хук Kimi Code хранит его в записи очереди отложенного вывода и, когда запись реально
//! ушла агенту, возвращает полем `ack` следующего `/recall` этой сессии (любое событие). Сервер
//! разбирает подтверждения ([`apply`]) до отбора подсказок и пишет отметки той же транзакцией,
//! что касание сессии.
//!
//! Токен — `<данные>.<подпись>`: данные — base64url без `=` от JSON
//! `{"v":1,"s":"<сессия>","n":"<номер, 32 hex>","t":<выдан, unix с>,"m":[{"o","k","t","p","r"}]}`
//! (отметка — владелец базы цели, вид цели `node | entry | blob`, id цели (у блоба — sha256),
//! часть, ревизия; не больше [`MARKS_MAX`] отметок, весь токен — не больше [`TOKEN_MAX`] байт);
//! подпись — HMAC-SHA256 данных с меткой назначения [`SIGN_LABEL`] случайным ключом процесса
//! (общего секрета подписи у сервера нет; ключ не хранится) **[решение контроллера M8.10]**.
//! После перезапуска сервера прежние токены не сходятся по подписи — пропуск с WARN, подсказка
//! может выйти ещё раз.
//!
//! Подтверждение засчитывается не больше одного раза: одноразовый номер погашается в памяти
//! процесса ([`Spent`]: на срок [`TOKEN_TTL_S`], не больше [`SPENT_MAX`] номеров — сверх них
//! старейшие забываются, и токены, выданные не позже забытого, не засчитываются). Повтор
//! (ответ до хука не дошёл, хук послал те же токены) — пропуск без записи.
//!
//! Цель отметки должна быть в области запроса: владелец базы — среди целей запроса, пространство
//! записи или заметки — среди пространств этой цели ([`zam_store::works::ref_spaces`]); иначе —
//! WARN и пропуск отметки. У блоба пространства нет — его отметка пишется только в
//! `session_seen` своей сессии, без `usage`.
use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{
    SeenItem, SeenKey, SeenTarget, UsageEvent, UsageKind, UsageSource, mark_seen_with_tokens,
    record_usages,
};

use crate::api::search::targets::SearchTarget;
use crate::api::sessions::RequestSession;
use crate::vault::crypto::{SecretKey, random_key};

/// Версия формата токена.
const VERSION: u32 = 1;
/// Отметок в токене, не больше (подсказок к ошибке — до `POST_TOOL_MAX`).
pub const MARKS_MAX: usize = 16;
/// Длина токена с подписью, байт.
pub const TOKEN_MAX: usize = 8 * 1024;
/// Подтверждений в одном запросе: больше — берутся последние (Ruling F17: без 400).
pub const ACK_MAX: usize = 32;
/// Длина части цели в отметке, символов.
const PART_MAX: usize = 256;
/// Срок токена, с: очередь хука хранит запись до суток и подтверждения — ещё до суток.
pub const TOKEN_TTL_S: u64 = 48 * 3600;
/// Погашенных номеров в памяти процесса, не больше (~2 МБ).
pub const SPENT_MAX: usize = 65_536;
/// Метка назначения подписи: ключ процесса подписывает только токены показа.
pub const SIGN_LABEL: &[u8] = b"zam/recall/defer_seen/v1\0";

/// Ключ подписи процесса (случайный, не хранится).
static KEY: LazyLock<SecretKey> = LazyLock::new(random_key);

/// Погашенные токены процесса.
static SPENT: Mutex<Spent> = Mutex::new(Spent::new());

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
    n: &'a str,
    t: u64,
    m: &'a [Mark],
}

#[derive(Deserialize)]
struct TokenIn {
    v: u32,
    s: String,
    n: String,
    t: u64,
    m: Vec<Mark>,
}

/// Разобранный токен показа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Сессия выдачи.
    pub session: String,
    /// Одноразовый номер.
    pub nonce: u128,
    /// Момент выдачи, unix с.
    pub issued: u64,
    /// Отметки показа: ключ и ревизия цели.
    pub marks: Vec<(SeenKey, i64)>,
}

/// HMAC-SHA256 (RFC 2104): ключ длиннее блока SHA-256 (64 байта) сначала хэшируется (§2), не
/// обрезается.
fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let hashed: [u8; 32];
    let key = if key.len() > BLOCK {
        hashed = Sha256::digest(key).into();
        &hashed[..]
    } else {
        key
    };
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for (i, b) in key.iter().enumerate() {
        ipad[i] ^= b;
        opad[i] ^= b;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}

/// Подпись данных токена `payload` ключом процесса.
fn sign(payload: &str) -> String {
    let key: &[u8; 32] = &KEY;
    let mut msg = SIGN_LABEL.to_vec();
    msg.extend_from_slice(payload.as_bytes());
    URL_SAFE_NO_PAD.encode(hmac(key, &msg))
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Отметка токена; показ документа вложения (`attachment`) в `session_seen` не пишется
/// (сервер отмечает блоб) — без отметки.
fn mark_of(key: &SeenKey, rev: i64) -> Option<Mark> {
    let (k, t) = match &key.target {
        SeenTarget::Ref(r) => (
            match r.kind {
                TargetKind::Node => "node",
                TargetKind::Entry => "entry",
                TargetKind::Attachment => return None,
            },
            r.id.to_string(),
        ),
        SeenTarget::Blob(sha) => ("blob", sha.clone()),
    };
    Some(Mark {
        o: key.owner_id.to_string(),
        k: k.to_string(),
        t,
        p: key.part.clone(),
        r: rev,
    })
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

/// Токен `defer_seen`: сессия, новый одноразовый номер, момент выдачи и отметки `marks` (ключ
/// показа, ревизия) — первые [`MARKS_MAX`] (документ вложения — без отметки, [`mark_of`]);
/// токен длиннее [`TOKEN_MAX`] — без последних отметок, пока не уложится.
pub fn encode(session: &str, marks: &[(SeenKey, i64)]) -> String {
    let mut m: Vec<Mark> = marks
        .iter()
        .filter_map(|(k, r)| mark_of(k, *r))
        .take(MARKS_MAX)
        .collect();
    let nonce = format!("{:032x}", rand::random::<u128>());
    let issued = now_s();
    loop {
        let json = serde_json::to_vec(&TokenOut {
            v: VERSION,
            s: session,
            n: &nonce,
            t: issued,
            m: &m,
        })
        .unwrap_or_default();
        let payload = URL_SAFE_NO_PAD.encode(json);
        let token = format!("{payload}.{}", sign(&payload));
        if token.len() <= TOKEN_MAX || m.is_empty() {
            return token;
        }
        m.pop();
    }
}

/// Разбор токена [`encode`]: длиннее [`TOKEN_MAX`], без подписи или с чужой подписью (подделка,
/// выдан до перезапуска сервера), не base64url, не JSON токена, чужая версия, плохой номер,
/// больше [`MARKS_MAX`] отметок или плохая отметка — причина ошибкой.
pub fn decode(token: &str) -> Result<Token, String> {
    if token.len() > TOKEN_MAX {
        return Err(format!("токен длиннее {TOKEN_MAX} байт"));
    }
    let (payload, sig) = token
        .trim()
        .split_once('.')
        .ok_or_else(|| "токен без подписи".to_string())?;
    if !crate::auth::ct_eq(sign(payload).as_bytes(), sig.as_bytes()) {
        return Err("подпись не сходится (подделка или токен до перезапуска сервера)".into());
    }
    let raw = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|e| format!("не base64url: {e}"))?;
    let t: TokenIn = serde_json::from_slice(&raw).map_err(|e| format!("не токен показа: {e}"))?;
    if t.v != VERSION {
        return Err(format!("версия токена {}", t.v));
    }
    let nonce = Some(&t.n)
        .filter(|n| n.len() == 32)
        .and_then(|n| u128::from_str_radix(n, 16).ok())
        .ok_or_else(|| format!("номер токена «{}»", t.n))?;
    if t.m.len() > MARKS_MAX {
        return Err(format!("отметок больше {MARKS_MAX}"));
    }
    let marks = t.m.into_iter().map(key_of).collect::<Result<Vec<_>, _>>()?;
    Ok(Token {
        session: t.s,
        nonce,
        issued: t.t,
        marks,
    })
}

/// Почему подтверждение не засчитано [`Spent::spend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// Старше [`TOKEN_TTL_S`].
    Expired,
    /// Выдан не позже забытого сверх [`SPENT_MAX`] номера.
    Forgotten,
    /// Уже засчитан.
    Repeat,
}

/// Погашенные номера: (момент выдачи, номер) и порог забытого (момент выдачи старейшего
/// номера, забытого сверх предела).
struct Spent {
    set: BTreeSet<(u64, u128)>,
    floor: u64,
}

impl Spent {
    const fn new() -> Spent {
        Spent {
            set: BTreeSet::new(),
            floor: 0,
        }
    }

    /// Погасить номер `nonce` токена, выданного в `issued`, в момент `now`: не больше `max`
    /// номеров (сверх — старейшие забываются, порог поднимается).
    fn spend(&mut self, issued: u64, nonce: u128, now: u64, max: usize) -> Result<(), Refused> {
        let cutoff = now.saturating_sub(TOKEN_TTL_S);
        if issued < cutoff {
            return Err(Refused::Expired);
        }
        while self.set.first().is_some_and(|&(t, _)| t < cutoff) {
            self.set.pop_first();
        }
        if issued <= self.floor {
            return Err(Refused::Forgotten);
        }
        if !self.set.insert((issued, nonce)) {
            return Err(Refused::Repeat);
        }
        while self.set.len() > max {
            if let Some((t, _)) = self.set.pop_first() {
                self.floor = self.floor.max(t);
            }
        }
        Ok(())
    }
}

/// Ссылка `i:`/`n:` цели для [`zam_store::works::ref_spaces`]; у блоба — нет.
fn ref_str(t: &SeenTarget) -> Option<String> {
    match t {
        SeenTarget::Ref(r) if r.kind == TargetKind::Entry => Some(format!("i:{}", r.id)),
        SeenTarget::Ref(r) if r.kind == TargetKind::Node => Some(format!("n:{}", r.id)),
        _ => None,
    }
}

/// Цель запроса, в области которой отметка `key` (см. модуль): номер в `targets` или причина.
fn target_of(
    targets: &[SearchTarget],
    spaces: &HashMap<Id, HashMap<String, Id>>,
    key: &SeenKey,
) -> Result<usize, &'static str> {
    let mine = |t: &&SearchTarget| t.owner == key.owner_id;
    let Some(r) = ref_str(&key.target) else {
        return targets
            .iter()
            .position(|t| mine(&t))
            .ok_or("владелец цели вне области запроса");
    };
    let space = spaces
        .get(&key.owner_id)
        .and_then(|m| m.get(&r))
        .ok_or("цель не найдена в базе владельца")?;
    targets
        .iter()
        .position(|t| mine(&t) && t.spaces.iter().any(|s| s.id == *space))
        .ok_or("пространство цели вне области запроса")
}

/// Подтверждения показа `acks` (поле `ack` запроса; больше [`ACK_MAX`] — последние): токен
/// сессии запроса `s` с верной подписью, ещё не засчитанный, цели — в области запроса
/// `targets` (см. модуль) → `session_seen` в эпоху `s.touch.epoch` (той же транзакцией, что
/// касание сессии) и `usage(recall_shown)` с источником `post_tool` в базе цели от пользователя
/// `user`. Плохой или поддельный токен, токен чужой сессии, устаревший, отметка вне области —
/// WARN и пропуск; повтор засчитанного — пропуск без WARN; сбой записи — WARN (ответ `/recall`
/// не портится).
pub async fn apply(s: &RequestSession, user: Id, targets: &[SearchTarget], acks: &[String]) {
    let acks = &acks[acks.len().saturating_sub(ACK_MAX)..];
    let now = now_s();
    let mut marks: Vec<(usize, SeenKey, i64)> = Vec::new();
    for (n, token) in acks.iter().enumerate() {
        let t = match decode(token) {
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
        if t.session != s.touch.id {
            tracing::warn!(
                ack = n,
                "recall: подтверждение показа другой сессии — пропущено"
            );
            continue;
        }
        let spent = SPENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .spend(t.issued, t.nonce, now, SPENT_MAX);
        match spent {
            Ok(()) => {}
            Err(Refused::Repeat) => {
                tracing::debug!(ack = n, "recall: подтверждение показа уже засчитано");
                continue;
            }
            Err(why) => {
                tracing::warn!(
                    ack = n,
                    reason = ?why,
                    "recall: подтверждение показа устарело — пропущено"
                );
                continue;
            }
        }
        marks.extend(t.marks.into_iter().map(|(k, r)| (n, k, r)));
    }
    if marks.is_empty() {
        return;
    }
    // пространства целей — одним чтением на базу владельца
    let mut spaces: HashMap<Id, HashMap<String, Id>> = HashMap::new();
    let mut refs: HashMap<Id, Vec<String>> = HashMap::new();
    for (_, k, _) in &marks {
        if let Some(r) = ref_str(&k.target) {
            refs.entry(k.owner_id).or_default().push(r);
        }
    }
    for (owner, list) in refs {
        let Some(t) = targets.iter().find(|t| t.owner == owner) else {
            continue;
        };
        match zam_store::works::ref_spaces(&t.db, &list).await {
            Ok(m) => {
                spaces.insert(owner, m);
            }
            Err(e) => tracing::warn!(
                error = %e,
                owner = %owner,
                "recall: пространства подтверждённых целей не прочитаны — отметки пропущены"
            ),
        }
    }
    let mut items: Vec<SeenItem> = Vec::new();
    let mut usage: HashMap<usize, Vec<UsageEvent>> = HashMap::new();
    for (n, key, rev) in marks {
        let i = match target_of(targets, &spaces, &key) {
            Ok(i) => i,
            Err(why) => {
                tracing::warn!(
                    ack = n,
                    owner = %key.owner_id,
                    reason = why,
                    "recall: цель подтверждения показа недоступна — отметка пропущена"
                );
                continue;
            }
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

    /// Подписанный токен с данными `v` (как [`encode`], но с любым содержимым).
    fn signed(v: &serde_json::Value) -> String {
        let payload = URL_SAFE_NO_PAD.encode(v.to_string());
        format!("{payload}.{}", sign(&payload))
    }

    fn nonce() -> String {
        format!("{:032x}", rand::random::<u128>())
    }

    /// HMAC-SHA256 — по вектору RFC 4231 (случай 2).
    #[test]
    fn hmac_rfc4231() {
        let mac = hmac(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// RFC 4231, случай 6: ключ 131 байт (длиннее блока) хэшируется, не обрезается (review T8 N2).
    #[test]
    fn hmac_rfc4231_long_key() {
        let mac = hmac(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    /// Токен разбирается обратно в ту же сессию и те же отметки; данные и подпись — base64url
    /// без `=`; у каждого токена свой номер, момент выдачи — сейчас.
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
            !t.contains('=') && !t.contains('+') && !t.contains('/') && t.matches('.').count() == 1,
            "{t}"
        );
        let back = decode(&t).unwrap();
        assert_eq!(back.session, "s-1");
        assert_eq!(back.marks, marks);
        assert!(now_s().abs_diff(back.issued) <= 5, "{}", back.issued);
        let other = decode(&encode("s-1", &marks)).unwrap();
        assert_ne!(other.nonce, back.nonce);
    }

    /// Не больше 16 отметок и 8 КиБ: лишние отметки отбрасываются с конца; документ вложения
    /// — без отметки (review T8 Minor 5: `decode` такой вид не принимает).
    #[test]
    fn limits() {
        let marks: Vec<(SeenKey, i64)> = (0..20).map(|i| (key(TargetKind::Entry), i)).collect();
        let back = decode(&encode("s", &marks)).unwrap().marks;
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
        let back = decode(&t).unwrap().marks;
        assert!(!back.is_empty() && back.len() < 16, "{}", back.len());
        assert_eq!(back[..], long[..back.len()]);
        let att = vec![
            (key(TargetKind::Attachment), 1),
            (key(TargetKind::Entry), 2),
        ];
        assert_eq!(decode(&encode("s", &att)).unwrap().marks, att[1..]);
    }

    /// Плохой токен — ошибка с причиной, без паники: без подписи, с чужой подписью, с данными,
    /// изменёнными после подписи, и плохим содержимым под верной подписью.
    #[test]
    fn bad_tokens() {
        let o = Id::new().to_string();
        let good = encode("s", &[(key(TargetKind::Entry), 1)]);
        let (payload, sig) = good.split_once('.').unwrap();
        // другая сессия в данных под прежней подписью
        let forged = {
            let raw = URL_SAFE_NO_PAD.decode(payload).unwrap();
            let mut v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            v["s"] = "чужая".into();
            format!("{}.{sig}", URL_SAFE_NO_PAD.encode(v.to_string()))
        };
        let mut flipped = good.clone();
        let last = if good.ends_with('A') { "B" } else { "A" };
        flipped.replace_range(good.len() - 1.., last);
        let mark =
            |k: &str, t: &str, p: &str| serde_json::json!({"o": o, "k": k, "t": t, "p": p, "r": 1});
        let n = nonce();
        for (bad, why) in [
            (String::new(), "без подписи"),
            ("не base64".to_string(), "без подписи"),
            ("A".repeat(TOKEN_MAX + 1), "длиннее"),
            (payload.to_string(), "без подписи"),
            (format!("{payload}."), "подпись"),
            (flipped, "подпись"),
            (forged, "подпись"),
            (format!("{payload}.{}", sign("другое")), "подпись"),
            (format!("@@.{}", sign("@@")), "не base64url"),
            (signed(&serde_json::json!([1, 2])), "не токен"),
            (
                signed(&serde_json::json!({"v": 2, "s": "s", "n": n, "t": 1, "m": []})),
                "версия",
            ),
            (
                signed(&serde_json::json!({"v": 1, "s": "s", "n": "xyz", "t": 1, "m": []})),
                "номер",
            ),
            (
                signed(&serde_json::json!({"v": 1, "s": "s", "n": n, "t": 1, "m": [
                    {"o": "x", "k": "entry", "t": o, "p": "recall", "r": 1}]})),
                "владелец",
            ),
            (
                signed(&serde_json::json!({"v": 1, "s": "s", "n": n, "t": 1,
                    "m": [mark("attachment", &o, "recall")]})),
                "вид",
            ),
            (
                signed(&serde_json::json!({"v": 1, "s": "s", "n": n, "t": 1,
                    "m": [mark("blob", "AB", "recall")]})),
                "вид",
            ),
            (
                signed(&serde_json::json!({"v": 1, "s": "s", "n": n, "t": 1,
                    "m": [mark("entry", &o, "")]})),
                "часть",
            ),
        ] {
            let e = decode(&bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        let many: Vec<serde_json::Value> = (0..17).map(|_| mark("entry", &o, "recall")).collect();
        let t = signed(&serde_json::json!({"v": 1, "s": "s", "n": n, "t": 1, "m": many}));
        assert!(decode(&t).unwrap_err().contains("16"));
    }

    /// Номер гасится один раз; токен старше срока не засчитывается; сверх предела старейшие
    /// номера забываются, и токены, выданные не позже забытого, не засчитываются.
    #[test]
    fn spent_once_bounded() {
        let now = 1_000_000;
        let mut s = Spent::new();
        assert_eq!(s.spend(now - 10, 1, now, 3), Ok(()));
        assert_eq!(s.spend(now - 10, 1, now, 3), Err(Refused::Repeat));
        assert_eq!(s.spend(now - 10, 2, now, 3), Ok(()), "другой номер");
        assert_eq!(
            s.spend(now - TOKEN_TTL_S - 1, 3, now, 3),
            Err(Refused::Expired)
        );
        assert_eq!(s.spend(now - 5, 4, now, 3), Ok(()));
        // четвёртый номер — старейший (now-10, 1) забыт, порог — now-10
        assert_eq!(s.spend(now - 1, 5, now, 3), Ok(()));
        assert_eq!(s.set.len(), 3);
        assert_eq!(s.floor, now - 10);
        assert_eq!(s.spend(now - 10, 1, now, 3), Err(Refused::Forgotten));
        assert_eq!(s.spend(now - 10, 9, now, 3), Err(Refused::Forgotten));
        assert_eq!(s.spend(now - 5, 4, now, 3), Err(Refused::Repeat));
        // по сроку номера уходят сами, предел не трогается
        let later = now + TOKEN_TTL_S - 2;
        assert_eq!(s.spend(later, 6, later, 3), Ok(()));
        assert_eq!(s.set.len(), 2, "{:?}", s.set);
        assert_eq!(s.floor, now - 10);
    }
}
