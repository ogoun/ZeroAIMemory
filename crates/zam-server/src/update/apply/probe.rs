//! Дочерние процессы помощника обновления со сроком (M8.9 T11, волна правок стыков W6.1–W6.2;
//! раскладка — M8.10 §11, M4): проба `zam-server --version` с опросом сигнала и вывод процесса
//! со сроком (откат баз). Не уложился или прерван — процесс убивается (`kill` и `wait`), а не
//! остаётся жить.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use zam_core::version::{self, TEST_VERSION_ENV, Version};

use super::signals::SIGNAL;
use super::{PROBE_SPARE, PROBE_TIMEOUT};

/// Сроки пробы распакованного сервера, начатой в `now` при сроке подготовки `deadline` (W6.1):
/// сама проба — до `now + PROBE_TIMEOUT`, её поток ждётся до большего из `deadline` и конца пробы
/// с запасом [`PROBE_SPARE`]. Проба у края срока подготовки продлевает его — текст отказа шага
/// называет этот срок от начала помощника ([`span_text`](super::span_text): «51 мин 5 с», если
/// проба началась за минуту до края 50 мин).
pub(super) fn probe_window(deadline: Instant, now: Instant) -> (Instant, Instant) {
    let probe_until = now + PROBE_TIMEOUT;
    (probe_until, deadline.max(probe_until + PROBE_SPARE))
}

/// Итог дочернего процесса со сроком ([`output_within`]): `status` — `None`, если процесс не
/// уложился и убит; вывод — что успел написать.
pub(super) struct LimitedOutput {
    pub(super) status: Option<std::process::ExitStatus>,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Запуск пробы `cmd` (`what` — как её назвать в ошибке) с выводом в память (первые 4 КиБ stdout)
/// и ожиданием выхода до `until`: опрос раз в 20 мс; срок вышел или `stop()` — процесс убивается
/// (`kill` и `wait`) и ошибка «не ответил за N с» или «прервано сигналом». Итог — код выхода и
/// вывод.
fn probe_output(
    mut cmd: Command,
    what: &str,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<(std::process::ExitStatus, String), String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{what} не запущен: {e}"))?;
    let mut out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = std::io::Read::read_to_string(&mut std::io::Read::take(o, 4096), &mut s);
        }
        s
    });
    let t0 = Instant::now();
    let status = loop {
        let halt = match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if stop() => " прервано сигналом".to_string(),
            Ok(None) if Instant::now() >= until => {
                let s = (t0.elapsed().as_millis() + 500) / 1000;
                format!(" не ответил за {s} с")
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) => format!(": {e}"),
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{what}{halt}"));
    };
    Ok((status, reader.join().unwrap_or_default()))
}

/// Запускает `cmd` (stdout и stderr — в память, читаются отдельными потоками) и ждёт выхода до
/// `limit`; не уложился — процесс убивается (`kill` и `wait`), `status` — `None`. Потоки чтения
/// ждутся до закрытия каналов: процесс без своих дочерних (`zam-server rollback` их не запускает)
/// закрывает их с выходом; внук, унаследовавший канал, держал бы ожидание до своего выхода.
pub(super) fn output_within(cmd: &mut Command, limit: Duration) -> std::io::Result<LimitedOutput> {
    fn drain<R: std::io::Read + Send + 'static>(p: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut p) = p {
                let _ = p.read_to_end(&mut v);
            }
            v
        })
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            res => {
                let _ = child.kill();
                let _ = child.wait();
                res?;
                break None;
            }
        }
    };
    Ok(LimitedOutput {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// Версия исполняемого файла сервера: `exe --version` (`zam-server X (sha)`, имя программы
/// снимается) без тестовой подмены версии вызывающего (`TEST_VERSION_ENV`), срок
/// [`PROBE_TIMEOUT`]; сигнал помощника ([`SIGNAL`]) прерывает пробу с убийством процесса.
pub fn probe_version(exe: &Path) -> Result<Version, String> {
    probe_version_until(exe, Instant::now() + PROBE_TIMEOUT, &|| {
        SIGNAL.load(Ordering::SeqCst) != 0
    })
}

/// [`probe_version`] до момента `until`; `stop` — флаг прерывания (сигнал помощника),
/// опрашивается в цикле ожидания. Срок вышел или флаг поднят — процесс пробы убивается (`kill` и
/// `wait`), а не бросается живым (M8.9, волна правок стыков, W6.2: зависший `--version` пережил
/// бы помощника).
pub fn probe_version_until(
    exe: &Path,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<Version, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .env_remove(TEST_VERSION_ENV)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = exe.parent() {
        cmd.current_dir(d);
    }
    let what = format!("{} --version", exe.display());
    let (status, text) = probe_output(cmd, &what, until, stop)?;
    if !status.success() {
        return Err(format!("{} --version завершился с {status}", exe.display()));
    }
    let line = text.lines().next().unwrap_or("").trim();
    line.split_once(' ')
        .and_then(|(_, rest)| version::parse(rest))
        .ok_or_else(|| format!("{} --version: не версия «{line}»", exe.display()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicI32;

    use super::*;
    use crate::update::apply::ROLLBACK_DBS_LIMIT;

    /// Процесс зависшей пробы (`ping -n 30` на Windows, `sleep 30` на Unix).
    fn hung() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        }
    }

    /// M8.9, волна правок стыков, W6.2: зависшая проба по сроку и по сигналу убивается (`kill` и
    /// `wait` — до возврата), а не остаётся жить; ошибка называет причину и фактический срок.
    /// Сроки — доли секунды вместо 2 мин.
    #[test]
    fn probe_kills_hung_child_on_deadline_and_signal() {
        let t0 = Instant::now();
        let e = probe_output(
            hung(),
            "проба",
            Instant::now() + Duration::from_millis(400),
            &|| false,
        )
        .unwrap_err();
        assert!(e.starts_with("проба не ответил за "), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        let flag = Arc::new(AtomicI32::new(0));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            f2.store(15, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let e = probe_output(
            hung(),
            "проба",
            Instant::now() + Duration::from_secs(60),
            &|| flag.load(Ordering::SeqCst) != 0,
        )
        .unwrap_err();
        assert_eq!(e, "проба прервано сигналом");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        // быстрая проба — код выхода и вывод
        let mut ok = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo zam-server 0.0.33"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo zam-server 0.0.33"]);
            c
        };
        ok.stdin(Stdio::null());
        let (st, out) =
            probe_output(ok, "проба", Instant::now() + PROBE_TIMEOUT, &|| false).unwrap();
        assert!(st.success());
        assert!(out.starts_with("zam-server 0.0.33"), "{out}");
    }

    /// M8.9 T11 (Приложение 8): откат баз ждётся со сроком — уложился: код выхода и вывод;
    /// не уложился: процесс убит быстро, `status` — `None`, успевший вывод сохранён. Срок —
    /// щедрый (60 мин): защита от зависания, а не предел обычного отката.
    #[test]
    fn output_within_kills_hung_child() {
        assert_eq!(ROLLBACK_DBS_LIMIT, Duration::from_secs(3600));
        let (mut fast, mut slow) = if cfg!(windows) {
            let mut f = Command::new("cmd");
            f.args(["/C", "echo готово"]);
            // ping сам по себе (без cmd): убийство процесса закрывает его каналы
            let mut s = Command::new("ping");
            s.args(["-n", "30", "127.0.0.1"]);
            (f, s)
        } else {
            let mut f = Command::new("sh");
            f.args(["-c", "echo готово"]);
            // exec: тот же процесс, убийство закрывает каналы
            let mut s = Command::new("sh");
            s.args(["-c", "echo начало; exec sleep 30"]);
            (f, s)
        };
        let out = output_within(&mut fast, Duration::from_secs(30)).unwrap();
        assert!(out.status.is_some_and(|s| s.success()));
        assert!(!out.stdout.is_empty());
        let t0 = Instant::now();
        let out = output_within(&mut slow, Duration::from_millis(500)).unwrap();
        assert!(out.status.is_none(), "не уложился — убит");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
    }
}
