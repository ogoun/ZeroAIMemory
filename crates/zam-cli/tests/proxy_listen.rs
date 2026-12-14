//! Приём посредника памяти `zam proxy serve` (M9.1 §7.1, §9.1, §10.1, §10.3; задачи 1–2): ключ
//! управляющих путей, 404, keep-alive, предел соединений, единственный экземпляр, занятый порт,
//! `run.json`, закрытие приёма, мягкое закрытие при отказах, закрытие соединения после ответа
//! при drain.
//!
//! Посредник — процесс `zam proxy serve --port 0` с домашним каталогом-песочницей (`HOME`,
//! `USERPROFILE`): порт — из строки `ready <порт>` в stdout. [`Proxy`] убивает процесс в `Drop`,
//! после теста он не остаётся.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use common::proxy::{IO_WAIT, Proxy, READY_WAIT, write_agents};
use common::upstream::{Scripted, SeenReqs, sha256_hex, upstream};
use serde_json::{Value, json};

/// Предел соединений посредника (§10.1).
const MAX_CONN: usize = 256;

/// Посредник в новой песочнице `name` с дополнительными аргументами `extra`.
fn start(name: &str, extra: &[&str]) -> Proxy {
    Proxy::start(common::sandbox("proxy-listen", name), extra)
}

/// Посредник с Claude Code, направленным на заглушку API.
fn routed(name: &str, script: Scripted) -> (Proxy, SeenReqs) {
    let (base, seen) = upstream(vec![script]);
    let home = common::sandbox("proxy-listen", name);
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true, "upstream": base}}}),
    );
    (Proxy::start(home, &[]), seen)
}

fn ok_json() -> Scripted {
    Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "application/json".into())],
        chunks: vec![(br#"{"ok":true}"#.to_vec(), Duration::ZERO)],
        content_length: true,
    }
}

impl Proxy {
    fn conn(&self) -> Conn {
        Conn::open(self.port)
    }
}

/// Соединение с посредником: запросы по одному, ответы — по `Content-Length`.
struct Conn {
    w: TcpStream,
    r: BufReader<TcpStream>,
}

impl Conn {
    fn open(port: u16) -> Conn {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(IO_WAIT)).unwrap();
        Conn {
            w: s.try_clone().unwrap(),
            r: BufReader::new(s),
        }
    }

    /// Запрос `method path` с ключом `key` (заголовок `X-Zam-Proxy-Key`) и ответ.
    fn send(
        &mut self,
        method: &str,
        path: &str,
        key: Option<&str>,
    ) -> std::io::Result<(u16, String)> {
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
        if let Some(k) = key {
            req.push_str(&format!("X-Zam-Proxy-Key: {k}\r\n"));
        }
        if method == "POST" {
            req.push_str("Content-Length: 0\r\n");
        }
        req.push_str("\r\n");
        self.w.write_all(req.as_bytes())?;
        self.response()
    }

    fn get(&mut self, path: &str, key: Option<&str>) -> (u16, String) {
        self.send("GET", path, key).unwrap()
    }

    /// Статус и тело ответа.
    fn response(&mut self) -> std::io::Result<(u16, String)> {
        let mut line = String::new();
        self.r.read_line(&mut line)?;
        let status = line
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| std::io::Error::other(format!("строка статуса: {line:?}")))?;
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            self.r.read_line(&mut h)?;
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                len = v.trim().parse().map_err(std::io::Error::other)?;
            }
        }
        let mut body = vec![0u8; len];
        self.r.read_exact(&mut body)?;
        Ok((status, String::from_utf8_lossy(&body).into_owned()))
    }
}

/// Ключ, отличный от `key` первым символом.
fn other_key(key: &str) -> String {
    let first = if key.starts_with('0') { '1' } else { '0' };
    format!("{first}{}", &key[1..])
}

/// §7.1: управляющий путь без ключа и с чужим ключом — 403; с ключом установки — 200 и
/// `{"zam":"proxy","version","pid"}`.
#[test]
fn proxy_health_requires_key() {
    let p = start("health-key", &[]);
    let key = p.key();
    assert_eq!(key.len(), 32, "{key}");
    let (status, body) = p.conn().get("/_zam/health", None);
    assert_eq!(status, 403, "{body}");
    let (status, body) = p.conn().get("/_zam/health", Some(&other_key(&key)));
    assert_eq!(status, 403, "{body}");
    let (status, body) = p.conn().get("/_zam/health", Some(&key));
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"zam\":\"proxy\""), "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["pid"], p.child.id());
}

/// §7.1: неизвестный префикс — 404 (без ключа: маршрутов агентов на этом пути нет); неизвестный
/// управляющий путь с ключом — тоже 404.
#[test]
fn proxy_unknown_prefix_404() {
    let p = start("unknown-404", &[]);
    let mut c = p.conn();
    let (status, body) = c.get("/v1/messages", None);
    assert_eq!(status, 404, "{body}");
    assert!(body.contains("\"zam\":\"proxy\""), "{body}");
    let (status, body) = c.get("/_zam/nope", Some(&p.key()));
    assert_eq!(status, 404, "{body}");
}

/// §10.1: два запроса `/_zam/health` в одном соединении; третий запрос (`/_zam/status`) видит
/// одно принятое соединение и три запроса.
#[test]
fn proxy_keepalive_two_requests() {
    let p = start("keepalive", &[]);
    let key = p.key();
    let mut c = p.conn();
    for i in 0..2 {
        if i == 1 {
            // Больше IDLE_POLL (250 мс): keep-alive не должен завершаться на проверке drain.
            std::thread::sleep(Duration::from_millis(400));
        }
        let (status, body) = c.get("/_zam/health", Some(&key));
        assert_eq!(status, 200, "запрос {i}: {body}");
        assert!(body.contains("\"zam\":\"proxy\""), "{body}");
    }
    let (status, body) = c.get("/_zam/status", Some(&key));
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["connections_total"], 1, "{body}");
    assert_eq!(v["connections"], 1, "{body}");
    assert_eq!(v["requests"], 3, "{body}");
}

/// Chunked-тело запроса собирается по границам кусков и передаётся вверх без потерь; следующий
/// запрос по тому же соединению тоже обслуживается.
#[test]
fn proxy_chunked_request_keepalive() {
    let (p, seen) = routed("chunked-request", ok_json());
    let key = p.key();
    let mut c = p.conn();
    write!(
        c.w,
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Transfer-Encoding: chunked\r\n\r\n1\r\n{{\r\n1\r\n}}\r\n0\r\n\r\n"
    )
    .unwrap();
    let (status, body) = c.response().unwrap();
    assert_eq!(status, 200, "{body}");
    let (status, body) = c.get("/_zam/health", Some(&key));
    assert_eq!(status, 200, "{body}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].body, b"{}");
}

/// `Expect: 100-continue`: сначала промежуточный 100 без тела, затем клиент шлёт тело и получает
/// окончательный ответ; вверх ушло именно тело после continue.
#[test]
fn proxy_expect_100_continue() {
    let (p, seen) = routed("expect-continue", ok_json());
    let key = p.key();
    let mut c = p.conn();
    write!(
        c.w,
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Expect: 100-continue\r\nContent-Length: 2\r\n\r\n"
    )
    .unwrap();
    let (status, body) = c.response().unwrap();
    assert_eq!(status, 100, "{body}");
    assert!(body.is_empty(), "{body}");
    c.w.write_all(b"{}").unwrap();
    let (status, body) = c.response().unwrap();
    assert_eq!(status, 200, "{body}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].body, b"{}");
}

/// Drain во время незавершённого запроса закрывает приём: управляющий запрос завершается,
/// незаконченное соединение закрывается без фиктивного ответа, процесс выходит с кодом 0.
#[test]
fn proxy_drain_mid_request_closes_connection() {
    let mut p = start("drain-mid-request", &[]);
    let key = p.key();
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut w = s.try_clone().unwrap();
    write!(
        w,
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Length: 100\r\n\r\n{{"
    )
    .unwrap();
    let (status, body) = p.conn().send("POST", "/_zam/drain", Some(&key)).unwrap();
    assert_eq!(status, 202, "{body}");
    let mut rest = Vec::new();
    let mut r = BufReader::new(s);
    r.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
    drop(w);
    assert_eq!(p.exit_code(), Some(0), "{}", p.stderr());
}

/// Отправить `head` и вслед `tail` байт мусора в отдельном потоке (посредник их не читает) и
/// прочитать ответ до закрытия соединения. Без мягкого закрытия посредник сбросил бы соединение
/// с непрочитанным входом (RST), и ответ мог не дойти (рецензия задачи 1, п. 3).
fn answer_with_unread_input(port: u16, head: Vec<u8>, tail: usize) -> String {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut w = s.try_clone().unwrap();
    let writer = std::thread::spawn(move || {
        let _ = w.write_all(&head);
        let _ = w.write_all(&vec![b'z'; tail]);
    });
    let mut text = String::new();
    let _ = (&s).read_to_string(&mut text);
    writer.join().unwrap();
    text
}

/// §10.1: 256 открытых соединений обслуживаются, 257-е получает 503 и закрытие — и когда шлёт
/// запрос с телом, которое посредник не читает (мягкое закрытие); соединение закрылось — место
/// освобождается.
#[test]
fn proxy_conn_limit_503() {
    let p = start("conn-limit", &[]);
    let key = p.key();
    let mut open = Vec::with_capacity(MAX_CONN);
    for i in 0..MAX_CONN {
        let mut c = p.conn();
        let (status, body) = c.get("/_zam/health", Some(&key));
        assert_eq!(status, 200, "соединение {i}: {body}");
        open.push(c);
    }
    let tail = 256 * 1024;
    let head = format!(
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Length: {tail}\r\n\r\n"
    );
    let text = answer_with_unread_input(p.port, head.into_bytes(), tail);
    assert!(text.starts_with("HTTP/1.1 503 "), "{text}");
    assert!(text.contains("Connection: close"), "{text}");
    drop(open.pop());
    let t0 = Instant::now();
    let body = loop {
        if let Ok((200, body)) = p.conn().send("GET", "/_zam/status", Some(&key)) {
            break body;
        }
        assert!(t0.elapsed() < IO_WAIT, "место не освободилось");
        std::thread::sleep(Duration::from_millis(50));
    };
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["rejected"].as_u64().unwrap() >= 1, "{body}");
}

/// §9.1: второй `zam proxy serve` с тем же домашним каталогом — код 4, первый работает дальше.
#[test]
fn proxy_second_serve_conflict() {
    let p = start("second-serve", &[]);
    let o = common::zam_cmd()
        .env("HOME", &p.home)
        .env("USERPROFILE", &p.home)
        .current_dir(&p.home)
        .args(["proxy", "serve", "--port", "0"])
        .timeout(READY_WAIT)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(4), "{err}");
    assert!(err.contains("посредник памяти уже запущен"), "{err}");
    assert!(
        o.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let (status, body) = p.conn().get("/_zam/health", Some(&p.key()));
    assert_eq!(status, 200, "{body}");
}

/// §10.3: порт `[proxy] port` занят чужой программой (`TcpListener` теста) — код 1 и совет
/// сменить `[proxy] port`.
#[test]
fn proxy_foreign_port_busy() {
    let home = common::sandbox("proxy-listen", "foreign-port");
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let cfg = home.join(".zeroaimemory");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), format!("[proxy]\nport = {port}\n")).unwrap();
    let o = common::zam_cmd()
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .current_dir(&home)
        .args(["proxy", "serve"])
        .timeout(READY_WAIT)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("[proxy] port"), "{err}");
    assert!(err.contains(&port.to_string()), "{err}");
    assert!(
        o.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    drop(busy);
}

/// §10.3: после `ready` в `run.json` — pid процесса `serve`, порт, версия, pid надзирателя из
/// скрытого `--supervisor-pid`, время запуска UTC.
#[test]
fn proxy_run_json_written() {
    let p = start("run-json", &["--supervisor-pid", "4242"]);
    let text = std::fs::read_to_string(p.home.join(".zeroaimemory").join("proxy").join("run.json"))
        .unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["serve_pid"], p.child.id(), "{text}");
    assert_eq!(v["port"], p.port, "{text}");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"), "{text}");
    assert_eq!(v["supervisor_pid"], 4242, "{text}");
    assert!(
        v["started_at"].as_str().is_some_and(|s| s.ends_with('Z')),
        "{text}"
    );
    // время создания `serve` — по нему остановка узнаёт свой процесс (решение контроллера M9.1)
    if cfg!(any(windows, target_os = "linux")) {
        assert!(v["serve_created"].as_u64().is_some(), "{text}");
        assert!(v["host"].as_str().is_some_and(|h| !h.is_empty()), "{text}");
    }
    // Linux — и тики от загрузки: от перевода часов не зависят
    assert_eq!(
        v["serve_start_ticks"].as_u64().is_some(),
        cfg!(target_os = "linux"),
        "{text}"
    );
}

/// §9.5: `POST /_zam/drain` — 202, строка `drained` в stdout, порт свободен; соединений нет —
/// `serve` выходит с кодом 0. `GET` на drain — 405.
#[test]
fn proxy_drain_prints_drained_and_exits() {
    let mut p = start("drain", &[]);
    let key = p.key();
    let (status, body) = p.conn().get("/_zam/drain", Some(&key));
    assert_eq!(status, 405, "{body}");
    let (status, body) = p.conn().send("POST", "/_zam/drain", Some(&key)).unwrap();
    assert_eq!(status, 202, "{body}");
    match p.lines.recv_timeout(IO_WAIT) {
        Ok(line) => assert_eq!(line, "drained"),
        Err(RecvTimeoutError::Timeout) => panic!("нет строки drained: {}", p.stderr()),
        Err(e) => panic!("stdout закрыт без drained ({e:?}): {}", p.stderr()),
    }
    // порт свободен сразу после drained
    let again = std::net::TcpListener::bind(("127.0.0.1", p.port));
    assert!(again.is_ok(), "{again:?}");
    drop(again);
    assert_eq!(p.exit_code(), Some(0), "{}", p.stderr());
}

/// Рецензия задачи 1, п. 3: отказы 413, 431 и 400 доходят до клиента, который ещё шлёт данные:
/// посредник дочитывает вход перед закрытием (не дольше 2 с и 1 МиБ), а не сбрасывает соединение.
#[test]
fn proxy_refusals_close_gently() {
    let p = start("refuse-gently", &[]);
    let key = p.key();
    let huge = 300u64 * 1024 * 1024;
    let cases: [(u16, String); 3] = [
        (
            413,
            format!(
                "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                 Content-Length: {huge}\r\n\r\n"
            ),
        ),
        (
            431,
            format!(
                "GET /k/{key}/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: {}\r\n\r\n",
                "a".repeat(80 * 1024)
            ),
        ),
        (400, "BROKEN\r\n\r\n".to_string()),
    ];
    for (want, head) in cases {
        let text = answer_with_unread_input(p.port, head.into_bytes(), 512 * 1024);
        assert!(
            text.starts_with(&format!("HTTP/1.1 {want} ")),
            "{want}: {text}"
        );
        assert!(text.contains("Connection: close"), "{want}: {text}");
        assert!(text.contains("\"zam\":\"proxy\""), "{want}: {text}");
    }
}

/// Рецензия задачи 1, п. 1: drain во время потока SSE — поток доходит до конца без потерь, а
/// соединение закрывается сразу после ответа: запрос, присланный следом, не обслуживается;
/// `serve` печатает `drained` и выходит с кодом 0.
#[test]
fn proxy_drain_mid_stream_closes_after_response() {
    use common::proxy::{header, read_chunk, read_head};
    let chunks = (0..4)
        .map(|i| {
            let pause = Duration::from_millis(if i == 0 { 0 } else { 300 });
            (
                format!("event: e\ndata: {{\"n\":{i}}}\n\n").into_bytes(),
                pause,
            )
        })
        .collect();
    let script = Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "text/event-stream".into())],
        chunks,
        content_length: false,
    };
    let want = sha256_hex(&script.body());
    let (base, _seen) = upstream(vec![script]);
    let home = common::sandbox("proxy-listen", "drain-mid-stream");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true, "upstream": base}}}),
    );
    let mut p = Proxy::start(home, &[]);
    let key = p.key();
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut r = BufReader::new(s);
    write!(
        w,
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Length: 2\r\n\r\n{{}}"
    )
    .unwrap();
    let (status, headers) = read_head(&mut r).unwrap();
    assert_eq!(status, 200, "{headers:?}");
    assert_eq!(header(&headers, "transfer-encoding"), Some("chunked"));
    assert_eq!(header(&headers, "connection"), None, "drain ещё не было");
    let mut got = read_chunk(&mut r).unwrap().expect("первый кусок");
    // поток идёт — закрыть приём
    let (st, body) = p.conn().send("POST", "/_zam/drain", Some(&key)).unwrap();
    assert_eq!(st, 202, "{body}");
    while let Some(c) = read_chunk(&mut r).unwrap() {
        got.extend_from_slice(&c);
    }
    assert_eq!(sha256_hex(&got), want, "поток дошёл без потерь");
    // ответ окончен: соединение закрыто сразу — следующий запрос не обслуживается
    let _ = write!(
        w,
        "GET /_zam/health HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\n\r\n"
    );
    let mut rest = Vec::new();
    let _ = r.read_to_end(&mut rest);
    assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
    drop((w, r));
    match p.lines.recv_timeout(IO_WAIT) {
        Ok(line) => assert_eq!(line, "drained"),
        Err(e) => panic!("нет строки drained ({e:?}): {}", p.stderr()),
    }
    assert_eq!(p.exit_code(), Some(0), "{}", p.stderr());
}
