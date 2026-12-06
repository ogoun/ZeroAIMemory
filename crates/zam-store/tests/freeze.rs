//! Замороженные часы `zam_store::time::freeze_now` (фича `test-hooks`, M6 §4.4). Отдельный
//! двоичный файл: часы общие для процесса, рядом с ними не идут тесты, читающие настоящее время.
//! Здесь же — сроки веб-сессий WebUI при замороженных часах (M8.10 §17.6б п. 2).
//! Запуск: `cargo test -p zam-store --features test-hooks --test freeze`.
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use zam_store::system::{SESSION_IDLE, SESSION_MAX, SESSION_RENEW_EVERY};
use zam_store::test_hooks::{FreezeGuard, hold_rechunk};
use zam_store::time::{fmt_ts, freeze_now, now, utc_today};
use zam_store::{DataDir, SystemStore};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn freeze_now_applies() {
    let t = ts("2026-10-10T14:03:22.123456Z");
    {
        let _g = freeze_now(t);
        assert_eq!(now(), t);
        assert_eq!(now(), t, "время не идёт");
        assert_eq!(utc_today().to_string(), "2026-10-10");
    }
    // после снятия — настоящие часы (блокировка тестовых точек без заморозки: параллельные
    // тесты файла часы сейчас не заморозят)
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let hold = rt.block_on(hold_rechunk());
    let real = Timestamp::now();
    assert!((now().as_second() - real.as_second()).abs() <= 1);
    drop(hold);
    // повторная заморозка после снятия — без взаимной блокировки
    let t2 = ts("2030-01-01T00:00:00Z");
    let _g = freeze_now(t2);
    assert_eq!(now(), t2);
}

/// Повторная заморозка из того же потока при живом guard — паника, а не вечное ожидание.
#[test]
#[should_panic(expected = "freeze_now: блокировка тестовых точек уже у этого потока")]
fn freeze_twice_same_thread_panics() {
    let _a = freeze_now(ts("2026-10-10T00:00:00Z"));
    let _b = freeze_now(ts("2026-10-11T00:00:00Z"));
}

/// `hold_rechunk` и затем `freeze_now` в том же потоке — тоже паника.
#[test]
#[should_panic(expected = "freeze_now: блокировка тестовых точек уже у этого потока")]
fn freeze_after_hold_rechunk_same_thread_panics() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _hold = rt.block_on(hold_rechunk());
    let _g = freeze_now(ts("2026-10-10T00:00:00Z"));
}

/// Guard другого потока — ожидание до его снятия, затем заморозка.
#[test]
fn freeze_waits_for_other_thread() {
    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let a = std::thread::spawn(move || {
        let _g = freeze_now(ts("2026-10-10T00:00:00Z"));
        held_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    held_rx.recv().unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    let b = std::thread::spawn(move || {
        let t2 = ts("2026-10-12T00:00:00Z");
        let _g = freeze_now(t2);
        done_tx.send(now()).unwrap();
    });
    // пока guard потока A жив, B ждёт
    assert!(done_rx.recv_timeout(Duration::from_millis(200)).is_err());
    release_tx.send(()).unwrap();
    assert_eq!(done_rx.recv().unwrap(), ts("2026-10-12T00:00:00Z"));
    a.join().unwrap();
    b.join().unwrap();
}

// ---------- скользящий срок веб-сессий WebUI (M8.10 §17.6б п. 2) ----------

/// Часы сценария: [`Clock::set`] снимает прежнюю заморозку и замораживает на новый момент
/// (повторный `freeze_now` при живом guard того же потока — паника).
struct Clock(Option<FreezeGuard>);

impl Clock {
    fn new(t: Timestamp) -> Clock {
        Clock(Some(freeze_now(t)))
    }

    fn set(&mut self, t: Timestamp) {
        self.0 = None;
        self.0 = Some(freeze_now(t));
    }
}

/// Вход сценариев.
const T0: &str = "2026-12-01T08:00:00Z";

/// `d` после входа [`T0`].
fn at(d: SignedDuration) -> Timestamp {
    ts(T0) + d
}

fn days(n: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * n)
}

async fn web_store(name: &str) -> (DataDir, SystemStore) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("freeze-web-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let dd = DataDir::open(&dir).unwrap();
    let s = SystemStore::open(&dd).unwrap();
    (dd, s)
}

/// Срок живой сессии `sid` по `get_web_session` (сессии нет — `None`).
async fn expiry(s: &SystemStore, sid: &str) -> Option<Timestamp> {
    s.get_web_session(sid).await.unwrap().map(|w| w.expires_at)
}

/// Сроки строк `web_sessions` прямо из базы — записанное, а не только отданное.
fn stored(dd: &DataDir) -> Vec<String> {
    let c = rusqlite::Connection::open(dd.system_db()).unwrap();
    let mut st = c
        .prepare("SELECT expires_at FROM web_sessions ORDER BY expires_at")
        .unwrap();
    st.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Срок сдвигается на `now + SESSION_IDLE` не чаще раза в `SESSION_RENEW_EVERY`: 9 мин 59 с после
/// входа (или прошлого сдвига) — без записи, ровно 10 мин — сдвиг.
#[tokio::test]
async fn session_renews_throttled() {
    assert_eq!(SESSION_IDLE, days(7));
    assert_eq!(SESSION_RENEW_EVERY, SignedDuration::from_mins(10));
    let (dd, s) = web_store("renew").await;
    let sec = SignedDuration::from_secs(1);
    let mut clock = Clock::new(at(SignedDuration::ZERO));
    let (sid, _) = s.create_web_session(None).await.unwrap();
    assert_eq!(stored(&dd), [fmt_ts(at(SESSION_IDLE))]);
    clock.set(at(SESSION_RENEW_EVERY - sec));
    assert_eq!(expiry(&s, &sid).await, Some(at(SESSION_IDLE)));
    assert_eq!(
        stored(&dd),
        [fmt_ts(at(SESSION_IDLE))],
        "раньше 10 мин — без записи"
    );
    let first = SESSION_RENEW_EVERY;
    clock.set(at(first));
    assert_eq!(expiry(&s, &sid).await, Some(at(first + SESSION_IDLE)));
    assert_eq!(stored(&dd), [fmt_ts(at(first + SESSION_IDLE))]);
    clock.set(at(first + SESSION_RENEW_EVERY - sec));
    assert_eq!(expiry(&s, &sid).await, Some(at(first + SESSION_IDLE)));
    assert_eq!(
        stored(&dd),
        [fmt_ts(at(first + SESSION_IDLE))],
        "от прошлого сдвига"
    );
    let second = first + SESSION_RENEW_EVERY;
    clock.set(at(second));
    assert_eq!(expiry(&s, &sid).await, Some(at(second + SESSION_IDLE)));
    assert_eq!(stored(&dd), [fmt_ts(at(second + SESSION_IDLE))]);
}

/// 7 суток без запросов — сессии нет, строка удалена; запрос за секунду до конца срока продлевает
/// её на 7 суток от себя, и дальше — снова 7 суток простоя.
#[tokio::test]
async fn session_idle_expires() {
    let (dd, s) = web_store("idle").await;
    let sec = SignedDuration::from_secs(1);
    let mut clock = Clock::new(at(SignedDuration::ZERO));
    let (idle, _) = s.create_web_session(None).await.unwrap();
    let (used, _) = s.create_web_session(None).await.unwrap();
    let touched = SESSION_IDLE - sec;
    clock.set(at(touched));
    assert_eq!(
        expiry(&s, &used).await,
        Some(at(touched + SESSION_IDLE)),
        "жива и продлена"
    );
    clock.set(at(SESSION_IDLE));
    assert_eq!(expiry(&s, &idle).await, None, "7 суток без запросов");
    assert_eq!(
        stored(&dd),
        [fmt_ts(at(touched + SESSION_IDLE))],
        "строка удалена"
    );
    assert!(expiry(&s, &used).await.is_some());
    clock.set(at(touched + SESSION_IDLE));
    assert_eq!(expiry(&s, &used).await, None, "7 суток после продления");
    assert!(stored(&dd).is_empty());
}

/// Запросы раз в 6 суток продлевают сессию, но не дальше 30 суток от входа; у предела срок не
/// растёт, ровно через 30 суток от входа сессии нет.
#[tokio::test]
async fn session_absolute_cap() {
    assert_eq!(SESSION_MAX, days(30));
    let (dd, s) = web_store("cap").await;
    let mut clock = Clock::new(at(SignedDuration::ZERO));
    let (sid, _) = s.create_web_session(None).await.unwrap();
    for (k, want) in [(6, 13), (12, 19), (18, 25), (24, 30)] {
        clock.set(at(days(k)));
        assert_eq!(expiry(&s, &sid).await, Some(at(days(want))), "сутки {k}");
    }
    clock.set(at(days(30) - SignedDuration::from_mins(1)));
    assert_eq!(expiry(&s, &sid).await, Some(at(SESSION_MAX)), "у предела");
    assert_eq!(stored(&dd), [fmt_ts(at(SESSION_MAX))]);
    clock.set(at(SESSION_MAX));
    assert_eq!(expiry(&s, &sid).await, None, "30 суток от входа");
    assert!(stored(&dd).is_empty());
}

/// Сессия прежнего выпуска (12 ч от входа, без продления) после обновления продлевается первым же
/// запросом и переживает свои 12 ч: обновление никого не выкидывает.
#[tokio::test]
async fn session_from_previous_release_renewed() {
    let (dd, s) = web_store("legacy").await;
    let mut clock = Clock::new(at(SignedDuration::ZERO));
    let (sid, _) = s.create_web_session(None).await.unwrap();
    let old = at(SignedDuration::from_hours(12));
    rusqlite::Connection::open(dd.system_db())
        .unwrap()
        .execute("UPDATE web_sessions SET expires_at = ?1", [fmt_ts(old)])
        .unwrap();
    let hour = SignedDuration::from_hours(1);
    clock.set(at(hour));
    assert_eq!(expiry(&s, &sid).await, Some(at(hour + SESSION_IDLE)));
    clock.set(at(SignedDuration::from_hours(13)));
    assert_eq!(
        expiry(&s, &sid).await,
        Some(at(SignedDuration::from_hours(13) + SESSION_IDLE))
    );
}
