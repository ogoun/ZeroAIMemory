//! Дочерние процессы помощника обновления со сроком (M8.9 T11, волна правок стыков W6.1–W6.2;
//! раскладка — M8.10 §11, M4): проба `zam-server --version` с опросом сигнала (общая с `zam
//! update` — `zam_core::probe`, M8.10 §11, M8) и вывод процесса со сроком (откат баз). Не
//! уложился или прерван — процесс убивается (`kill` и `wait`), а не остаётся жить.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use zam_core::probe::{self, ProbeError};
use zam_core::version::{self, Version};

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
/// бы помощника). Сама проба — общая с `zam update` (`zam_core::probe::version_until`, M8.10
/// §11, M8); тексты отказа — прежние ([`probe_text`]).
pub fn probe_version_until(
    exe: &Path,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<Version, String> {
    let what = format!("{} --version", exe.display());
    let line = probe::version_until(exe, &[], until, stop).map_err(|e| probe_text(&what, e))?;
    line.split_once(' ')
        .and_then(|(_, rest)| version::parse(rest))
        .ok_or_else(|| format!("{what}: не версия «{line}»"))
}

/// Текст отказа пробы `what` (`<exe> --version`): «… не запущен: …», «… не ответил за N с»,
/// «… прервано сигналом», «… завершился с …», ошибка ожидания выхода — «…: <ошибка>».
fn probe_text(what: &str, e: ProbeError) -> String {
    match e {
        ProbeError::Spawn(e) => format!("{what} не запущен: {e}"),
        ProbeError::Wait(e) => format!("{what}: {e}"),
        e => format!("{what} {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::apply::ROLLBACK_DBS_LIMIT;

    /// M8.9, волна правок стыков, W6.2; M8.10 §11 (M8): проба — общая (`zam_core::probe`, там
    /// же проверка убийства зависшего процесса по сроку и сигналу), тексты отказа помощника —
    /// прежние: «… не запущен: …», «… не ответил за N с», «… прервано сигналом», «… завершился с
    /// …»; нет файла — отказ запуска, программа без `--version` (сам тестовый бинарник) — код
    /// выхода.
    #[test]
    fn probe_texts_keep_wording() {
        let what = "/x/zam-server --version";
        let io = || std::io::Error::other("нет");
        assert_eq!(
            probe_text(what, ProbeError::Spawn(io())),
            "/x/zam-server --version не запущен: нет"
        );
        assert_eq!(
            probe_text(what, ProbeError::Wait(io())),
            "/x/zam-server --version: нет"
        );
        assert_eq!(
            probe_text(what, ProbeError::Timeout(Duration::from_millis(120_400))),
            "/x/zam-server --version не ответил за 120 с"
        );
        assert_eq!(
            probe_text(what, ProbeError::Stopped),
            "/x/zam-server --version прервано сигналом"
        );
        let until = Instant::now() + PROBE_TIMEOUT;
        let missing = std::env::current_exe()
            .unwrap()
            .with_file_name("no-such-zam-server");
        let e = probe_version_until(&missing, until, &|| false).unwrap_err();
        assert!(e.contains("--version не запущен: "), "{e}");
        let me = std::env::current_exe().unwrap();
        let e = probe_version_until(&me, until, &|| false).unwrap_err();
        assert!(e.contains("--version завершился с "), "{e}");
    }

    /// Файл-отметка [`hold_child`]: процесс ждёт её (не дольше 30 с), выходя — пишет
    /// `<отметка>.done`.
    const MARK_ENV: &str = "ZAM_TEST_PROBE_MARK";

    /// Дочерняя половина [`probe_version_stops_on_flag`]: «зависшая» проба — ждёт файл
    /// [`MARK_ENV`]. Без него — явное падение, а не пустой успех.
    #[test]
    #[ignore = "дочерняя половина probe_version_stops_on_flag"]
    fn hold_child() {
        let Some(mark) = std::env::var_os(MARK_ENV) else {
            panic!("дочерняя половина probe_version_stops_on_flag: без {MARK_ENV} не запускается");
        };
        let mark = std::path::PathBuf::from(mark);
        let t0 = Instant::now();
        while !mark.exists() && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut done = mark.into_os_string();
        done.push(".done");
        std::fs::write(done, "").unwrap();
    }

    /// M8.9, волна правок стыков, W6.2 (как до M8.10; рецензия задачи 2 M8.10, Minor 5): флаг
    /// остановки доходит через [`probe_version_until`] до настоящего процесса — зависшая проба
    /// `--version` прерывается («… прервано сигналом») быстро, а не по сроку. «Программа» —
    /// сценарий (Unix — `sh` с `exec` этого же тестового бинарника в режиме [`hold_child`],
    /// Windows — `.cmd`, запускающий его же).
    #[test]
    fn probe_version_stops_on_flag() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let dir = crate::test_util::dir_in_target("apply-probe-stop");
        let mark = dir.join("release");
        let done = dir.join("release.done");
        let me = std::env::current_exe().unwrap();
        let test = "update::apply::probe::tests::hold_child --ignored --exact --nocapture";
        let exe = if cfg!(windows) {
            let p = dir.join("hold.cmd");
            let text = format!(
                "@echo off\r\nset \"{MARK_ENV}={}\"\r\n\"{}\" {test}\r\n",
                mark.display(),
                me.display()
            );
            std::fs::write(&p, text).unwrap();
            p
        } else {
            let p = dir.join("hold.sh");
            let text = format!(
                "#!/bin/sh\nexport {MARK_ENV}='{}'\nexec '{}' {test}\n",
                mark.display(),
                me.display()
            );
            std::fs::write(&p, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            f2.store(true, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let res = probe_version_until(&exe, t0 + Duration::from_secs(60), &|| {
            flag.load(Ordering::SeqCst)
        });
        let waited = t0.elapsed();
        // Windows: убит `cmd.exe`, его ребёнок ждёт отметку — отпустить до проверок
        std::fs::write(&mark, "").unwrap();
        if cfg!(windows) {
            let t1 = Instant::now();
            while !done.exists() && t1.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let e = res.unwrap_err();
        assert!(e.ends_with("--version прервано сигналом"), "{e}");
        assert!(e.starts_with(&exe.display().to_string()), "{e}");
        assert!(waited < Duration::from_secs(15), "{waited:?}");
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
