//! Приём посредника памяти `zam proxy serve` (M9.1 §7.1, §9.1, §10.1, §10.3; задача 1): ключ
//! управляющих путей, 404, keep-alive, предел соединений, единственный экземпляр, занятый порт,
//! `run.json`, закрытие приёма.
//!
//! Посредник — процесс `zam proxy serve --port 0` с домашним каталогом-песочницей (`HOME`,
//! `USERPROFILE`): порт — из строки `ready <порт>` в stdout. [`Proxy`] убивает процесс в `Drop`,
//! после теста он не остаётся.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Срок строки `ready <порт>` от запуска.
const READY_WAIT: Duration = Duration::from_secs(30);
/// Срок ответа посредника и выхода процесса.
const IO_WAIT: Duration = Duration::from_secs(10);
/// Предел соединений посредника (§10.1).
const MAX_CONN: usize = 256;

/// Запущенный `zam proxy serve`; процесс убивается в `Drop`.
struct Proxy {
    child: Child,
    port: u16,
    home: PathBuf,
    /// Строки stdout после `ready`.
    lines: Receiver<String>,
}

impl Proxy {
    /// Посредник в новой песочнице `name` с дополнительными аргументами `extra`.
    fn start(name: &str, extra: &[&str]) -> Proxy {
        let home = common::sandbox("proxy-listen", name);
        let mut child = common::zam_std()
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&home)
            .args(["proxy", "serve", "--port", "0"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut p = Proxy {
            child,
            port: 0,
            home,
            lines: rx,
        };
        let line = match p.lines.recv_timeout(READY_WAIT) {
            Ok(l) => l,
            Err(e) => panic!("нет строки ready ({e:?}): {}", p.stderr()),
        };
        p.port = line
            .strip_prefix("ready ")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("ожидалась строка «ready <порт>»: {line}"));
        p
    }

    /// stderr процесса (процесс убивается).
    fn stderr(&mut self) -> String {
        let _ = self.child.kill();
        let mut s = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut s);
        }
        s
    }

    /// Ключ установки из `~/.zeroaimemory/proxy/key` песочницы.
    fn key(&self) -> String {
        std::fs::read_to_string(self.home.join(".zeroaimemory").join("proxy").join("key")).unwrap()
    }

    fn conn(&self) -> Conn {
        Conn::open(self.port)
    }

    /// Код выхода процесса, не дольше [`IO_WAIT`].
    fn exit_code(&mut self) -> Option<i32> {
        let t0 = Instant::now();
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s.code();
            }
            assert!(t0.elapsed() < IO_WAIT, "посредник не вышел за {IO_WAIT:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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
    let p = Proxy::start("health-key", &[]);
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
    let p = Proxy::start("unknown-404", &[]);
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
    let p = Proxy::start("keepalive", &[]);
    let key = p.key();
    let mut c = p.conn();
    for i in 0..2 {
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

/// §10.1: 256 открытых соединений обслуживаются, 257-е получает 503 и закрытие; соединение
/// закрылось — место освобождается.
#[test]
fn proxy_conn_limit_503() {
    let p = Proxy::start("conn-limit", &[]);
    let key = p.key();
    let mut open = Vec::with_capacity(MAX_CONN);
    for i in 0..MAX_CONN {
        let mut c = p.conn();
        let (status, body) = c.get("/_zam/health", Some(&key));
        assert_eq!(status, 200, "соединение {i}: {body}");
        open.push(c);
    }
    let mut extra = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    extra.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut text = String::new();
    let _ = extra.read_to_string(&mut text);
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
    let p = Proxy::start("second-serve", &[]);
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
    let p = Proxy::start("run-json", &["--supervisor-pid", "4242"]);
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
}

/// §9.5: `POST /_zam/drain` — 202, строка `drained` в stdout, порт свободен; соединений нет —
/// `serve` выходит с кодом 0. `GET` на drain — 405.
#[test]
fn proxy_drain_prints_drained_and_exits() {
    let mut p = Proxy::start("drain", &[]);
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
