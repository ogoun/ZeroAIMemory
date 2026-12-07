//! Посредник памяти `zam proxy serve` процессом для интеграционных тестов (M9.1, задачи 1–2):
//! у `zam-cli` нет цели lib, поэтому посредник в процессе теста не поднять.
//!
//! - [`Proxy::start`] — `zam proxy serve --port 0` с домашним каталогом `home` (`HOME`,
//!   `USERPROFILE`) и чистым окружением [`super::zam_std`] ([`Proxy::start_env`] — с добавками);
//!   порт — из строки `ready <порт>` в stdout. Процесс убивается в `Drop`: после теста он не
//!   остаётся.
//! - [`write_agents`] — `agents.json` посредника в домашнем каталоге теста (до запуска или во
//!   время работы: посредник перечитывает файл при изменении).
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Срок строки `ready <порт>` от запуска.
pub const READY_WAIT: Duration = Duration::from_secs(30);
/// Срок ответа посредника и выхода процесса.
pub const IO_WAIT: Duration = Duration::from_secs(10);

/// Каталог посредника `<home>/.zeroaimemory/proxy`.
pub fn proxy_dir(home: &Path) -> PathBuf {
    home.join(".zeroaimemory").join("proxy")
}

/// `agents.json` посредника в домашнем каталоге `home`.
pub fn write_agents(home: &Path, v: &serde_json::Value) {
    let d = proxy_dir(home);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("agents.json"), serde_json::to_vec_pretty(v).unwrap()).unwrap();
}

/// Запущенный `zam proxy serve`; процесс убивается в `Drop`.
pub struct Proxy {
    pub child: Child,
    pub port: u16,
    pub home: PathBuf,
    /// Строки stdout после `ready`.
    pub lines: Receiver<String>,
}

impl Proxy {
    /// Посредник с домашним каталогом `home` и дополнительными аргументами `extra`.
    pub fn start(home: PathBuf, extra: &[&str]) -> Proxy {
        Proxy::start_env(home, extra, &[])
    }

    /// [`Proxy::start`] с переменными окружения `envs` поверх чистого (прокси окружения,
    /// тестовые подмены `ZAM_TEST_*`).
    pub fn start_env(home: PathBuf, extra: &[&str], envs: &[(&str, &str)]) -> Proxy {
        let mut child = super::zam_std()
            .envs(envs.iter().copied())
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
    pub fn stderr(&mut self) -> String {
        let _ = self.child.kill();
        let mut s = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut s);
        }
        s
    }

    /// Ключ установки из `~/.zeroaimemory/proxy/key` песочницы.
    pub fn key(&self) -> String {
        std::fs::read_to_string(proxy_dir(&self.home).join("key")).unwrap()
    }

    /// Журнал посредника `~/.zeroaimemory/logs/proxy.log` песочницы (нет — пусто).
    pub fn log(&self) -> String {
        std::fs::read_to_string(
            self.home
                .join(".zeroaimemory")
                .join("logs")
                .join("proxy.log"),
        )
        .unwrap_or_default()
    }

    /// Код выхода процесса, не дольше [`IO_WAIT`].
    pub fn exit_code(&mut self) -> Option<i32> {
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

/// Строка статуса и заголовки ответа (имена — как пришли).
pub fn read_head(r: &mut impl BufRead) -> std::io::Result<(u16, Vec<(String, String)>)> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("строка статуса: {line:?}")))?;
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let h = h.trim_end();
        if h.is_empty() {
            return Ok((status, headers));
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
}

/// Первое значение заголовка `name` (имя — без учёта регистра).
pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Один кусок тела `chunked`; нулевой (конец) — `None`, трейлеры прочитаны.
pub fn read_chunk(r: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let size = line.trim().split(';').next().unwrap_or("").trim();
    let size = usize::from_str_radix(size, 16)
        .map_err(|e| std::io::Error::other(format!("размер куска {line:?}: {e}")))?;
    if size == 0 {
        loop {
            let mut t = String::new();
            if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                return Ok(None);
            }
        }
    }
    let mut b = vec![0u8; size];
    r.read_exact(&mut b)?;
    let mut crlf = [0u8; 2];
    r.read_exact(&mut crlf)?;
    if &crlf != b"\r\n" {
        return Err(std::io::Error::other("нет CRLF после куска"));
    }
    Ok(Some(b))
}

/// Тело ответа по заголовкам `headers`: `chunked`, `Content-Length` или до конца соединения.
pub fn read_body(r: &mut impl BufRead, headers: &[(String, String)]) -> std::io::Result<Vec<u8>> {
    if header(headers, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut body = Vec::new();
        while let Some(c) = read_chunk(r)? {
            body.extend_from_slice(&c);
        }
        return Ok(body);
    }
    if let Some(n) = header(headers, "content-length") {
        let n: usize = n.parse().map_err(std::io::Error::other)?;
        let mut body = vec![0u8; n];
        r.read_exact(&mut body)?;
        return Ok(body);
    }
    let mut body = Vec::new();
    r.read_to_end(&mut body)?;
    Ok(body)
}
