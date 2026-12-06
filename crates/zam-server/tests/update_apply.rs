//! Помощник обновления `zam-server update apply` целиком (M8.9 §5.3, §9): `apply::run_with_env`
//! в процессе теста с поддельным API выпусков (`common::fake_github`) и тестовой службой —
//! настоящий `zam-server serve` из каталога установки теста. Окружение слоя `ZAM_*` конфигурации
//! помощника — пустое (`run_with_env`, `execute_with_env`, фича `test-hooks`): `ZAM_*` окружения
//! теста (например `ZAM_REQUIRE_ML` в CI) — не ключи конфигурации.
//!
//! «Старый» и «новый» сервер — один отладочный бинарник пакета (решение R1): версию даёт
//! файл-спутник `zam-server[.exe].test-version`; в архиве «нового» комплекта он лежит рядом с exe
//! и после замены попадает в каталог установки. Архив комплекта собирается в тесте (zip на
//! Windows, tar.gz на Linux; каталог верхнего уровня `zam-server-<V>-<платформа>-cpu/`).
//! Серверы тестов закрываются и при падении теста (`Drop` тестовой службы).
//!
//! Только отладочная сборка: тестовая подмена версии; в `--release` файл пропускается (M8.10
//! §11, D42).
#![cfg(debug_assertions)]
mod common;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::fake_github::{FakeGithub, FakeRelease, FakeReply, REPO, sha256_hex};
use serde_json::json;
use zam_core::version::{PLATFORM, Version, parse};
use zam_server::update::apply::pending::{self, Pending, Phase};
use zam_server::update::apply::{self, ApplyArgs, Outcome, Source};
use zam_server::update::control::{NoService, ServiceControl};
use zam_server::update::install;
use zam_server::update::job::{self, JobState, JobStatus};

const OLD: &str = "0.0.33-m8.9";
const NEW: &str = "0.0.34-m9";
/// Имя копии перед обновлением в задаче сервера ([`Stand::request`]).
const BACKUP: &str = "2026-12-03_100000";
/// Номер SIGTERM (Linux) — флаг прерывания тестов.
const SIGTERM: i32 = 15;

fn v(s: &str) -> Version {
    parse(s).unwrap()
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "zam-server.exe"
    } else {
        "zam-server"
    }
}

fn sidecar(dir: &Path) -> PathBuf {
    dir.join(format!("{}.test-version", exe_name()))
}

#[track_caller]
fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Копия миграции «этой задачи»: `mtime` через час — не раньше начала помощника (M8.10 §9.2.2:
/// `since` — часы помощника, а не `started_at` из `status.json`).
fn fresh_bak(p: &Path) {
    std::fs::write(p, b"not a db").unwrap();
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))
        .unwrap();
}

/// Каталог верхнего уровня комплекта версии `ver`.
fn top(ver: &str) -> String {
    format!("zam-server-{ver}-{PLATFORM}-cpu")
}

/// Архив комплекта версии `ver`: отладочный `zam-server` пакета, его файл-спутник с `ver`,
/// `README-install.md` и `deploy/models.toml`.
fn bundle(ver: &str) -> Vec<u8> {
    bundle_with(
        ver,
        std::fs::read(env!("CARGO_BIN_EXE_zam-server")).unwrap(),
    )
}

/// [`bundle`] с исполняемым файлом `exe` вместо отладочного `zam-server`.
fn bundle_with(ver: &str, exe: Vec<u8>) -> Vec<u8> {
    let t = top(ver);
    let files: Vec<(String, Vec<u8>, u32)> = vec![
        (format!("{t}/{}", exe_name()), exe, 0o755),
        (
            format!("{t}/{}.test-version", exe_name()),
            ver.into(),
            0o644,
        ),
        (
            format!("{t}/README-install.md"),
            format!("readme {ver}").into(),
            0o644,
        ),
        (format!("{t}/deploy/models.toml"), b"models".to_vec(), 0o644),
    ];
    let mut out = Vec::new();
    if cfg!(windows) {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut out));
        for (name, bytes, mode) in &files {
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .large_file(true)
                .unix_permissions(*mode);
            z.start_file(name.as_str(), o).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
    } else {
        let gz = flate2::write::GzEncoder::new(&mut out, flate2::Compression::none());
        let mut b = tar::Builder::new(gz);
        for (name, bytes, mode) in &files {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(*mode);
            h.set_entry_type(tar::EntryType::Regular);
            b.append_data(&mut h, name, bytes.as_slice()).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }
    out
}

/// Выпуск `v<ver>` с комплектом этой платформы и `SHA256SUMS`.
fn release(ver: &str) -> FakeRelease {
    FakeRelease::new(&format!("v{ver}"))
        .bundle(PLATFORM, "cpu", bundle(ver))
        .with_sums()
}

/// Каталог установки теста: отладочный `zam-server` под версией [`OLD`] ([`install_exe`]),
/// прежний `README-install.md`, `config.toml` с относительным `data_dir = "data"` (как на
/// Windows рядом с exe), `[update]` — поддельный API.
///
/// След на диске (раунд CI задачи 5 M8.10: CI Linux, run 47587665624 — стенды набора заполнили
/// 105 ГБ раннера): exe пакета на Linux — около 470 МБ, обновление стенда пишет его ещё в
/// загрузку, `stage`, копию отката и на место в установке. Стенд прошедшего теста удаляется при
/// уничтожении (`Drop`), упавшего — остаётся для разбора.
struct Stand {
    root: PathBuf,
    install: PathBuf,
    data: PathBuf,
    config: PathBuf,
    addr: SocketAddr,
}

/// Exe пакета в каталог установки стенда: Unix — жёсткая ссылка на собранный бинарник (места не
/// занимает; помощник exe на месте не переписывает — копия в откат, затем `rename` поверх; путь
/// запуска — ссылка, `current_exe` и файл-спутник — в установке), другая ФС (`EXDEV`) — копия,
/// иная ошибка — падение теста. Windows — копия: запущенный образ занят под всеми своими именами,
/// и `rename` поверх ссылки на exe, который в этот момент выполняет любой другой тест, уходил бы
/// в ветку «занятый файл» (`*.old-<n>`) — поведение помощника зависело бы от соседних тестов.
///
/// Прежний `dst` (остаток стенда, чей каталог `common::tmp` не удалил, например после прогона от
/// root) сначала удаляется, а не перезаписывается: это может быть ссылка на тот же собранный
/// бинарник, и `fs::copy` поверх неё обнулил бы его самого (раунд CI задачи 5, рецензия, Minor 1).
fn install_exe(dst: &Path) {
    let src = Path::new(env!("CARGO_BIN_EXE_zam-server"));
    if let Err(e) = std::fs::remove_file(dst)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        panic!("прежний exe стенда {} не удалён: {e}", dst.display());
    }
    #[cfg(unix)]
    match std::fs::hard_link(src, dst) {
        Ok(()) => return,
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {}
        Err(e) => panic!(
            "exe стенда {} не связан с {}: {e}",
            dst.display(),
            src.display()
        ),
    }
    std::fs::copy(src, dst).unwrap_or_else(|e| {
        panic!(
            "exe стенда {} не скопирован из {}: {e}",
            dst.display(),
            src.display()
        )
    });
}

/// Удаляет каталог стенда `root`. Windows: образ только что остановленной службы стенда может
/// быть занят ещё мгновение — несколько попыток; не удалён — предупреждение прямо в stderr
/// процесса (`writeln!`, не `eprintln!`: вывод макросов прошедшего теста libtest перехватывает),
/// тест не падает. В `cargo test` (CI) строка видна всегда; nextest показывает stderr прошедших
/// тестов только с `--success-output`.
fn remove_stand(root: &Path) {
    let mut last = None;
    for _ in 0..50 {
        match std::fs::remove_dir_all(root) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = writeln!(
        std::io::stderr(),
        "предупреждение: стенд {} не удалён: {last:?}",
        root.display()
    );
}

/// Тест прошёл — стенд удаляется; упал (`panicking`) — остаётся для разбора. Тестовая служба
/// стенда к этому моменту остановлена: [`TestCtl`] создаётся после стенда и уничтожается раньше.
impl Drop for Stand {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("стенд оставлен для разбора: {}", self.root.display());
        } else {
            remove_stand(&self.root);
        }
    }
}

impl Stand {
    fn new(name: &str, gh: &FakeGithub) -> Stand {
        Self::with_api(name, &gh.api_url())
    }

    fn with_api(name: &str, api_url: &str) -> Stand {
        let root = common::tmp(&format!("update-apply-{name}"));
        let install = root.join("install");
        std::fs::create_dir_all(&install).unwrap();
        install_exe(&install.join(exe_name()));
        std::fs::write(sidecar(&install), OLD).unwrap();
        std::fs::write(install.join("README-install.md"), "readme old").unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, common::qdrant::free_port()));
        let mut c = common::cfg_in(PathBuf::from("data"));
        c.server.bind = addr;
        c.update.api_url = api_url.to_string();
        c.update.repo = REPO.into();
        let config = install.join("config.toml");
        std::fs::write(&config, toml::to_string(&c).unwrap()).unwrap();
        let data = install.join("data");
        std::fs::create_dir_all(&data).unwrap();
        Stand {
            root,
            install,
            data,
            config,
            addr,
        }
    }

    fn update_dir(&self) -> PathBuf {
        self.data.join("update")
    }

    /// Рабочий каталог помощника: Linux — `<установка>/.update`, Windows — `<data>/update`.
    fn work(&self) -> PathBuf {
        if cfg!(windows) {
            self.update_dir()
        } else {
            self.install.join(".update")
        }
    }

    fn args(&self, source: Source) -> ApplyArgs {
        ApplyArgs {
            config: self.config.clone(),
            service: None,
            install_dir: Some(self.install.clone()),
            source,
            no_service: false,
            start_timeout: Some(Duration::from_secs(60)),
            interrupt: None,
        }
    }

    /// Задача, как её начинает сервер (`POST /admin/update/apply`): `status.json` — `requested`
    /// с копией перед обновлением [`BACKUP`], затем `request.json` (с лишними полями `extra`).
    fn request(&self, to: &str, extra: serde_json::Value) {
        let dir = self.update_dir();
        let st = JobStatus {
            job: "job-1".into(),
            from: OLD.into(),
            to: to.into(),
            state: JobState::Requested,
            started_at: "2026-12-03T10:00:00.000000Z".into(),
            updated_at: "2026-12-03T10:00:01.000000Z".into(),
            message: Some(BACKUP.into()),
            error: None,
            backup: Some(BACKUP.into()),
        };
        job::write_status(&dir, &st).unwrap();
        let mut req = json!({
            "version": to,
            "requested_at": "2026-12-03T10:00:01.000000Z",
            "by": "webui",
        });
        if let (Some(r), Some(e)) = (req.as_object_mut(), extra.as_object()) {
            r.extend(e.clone());
        }
        std::fs::write(
            dir.join(job::REQUEST_FILE),
            serde_json::to_vec_pretty(&req).unwrap(),
        )
        .unwrap();
    }

    fn health(&self) -> impl Fn(&Version) -> bool + use<> {
        apply::health_check(&format!("http://{}/api/v1/health", self.addr))
    }
}

/// Как ведёт себя «новая» версия при запуске тестовой службой.
#[derive(Clone, Copy, PartialEq)]
enum NewStart {
    /// Запускается как есть.
    Ok,
    /// Падает сразу: процесса нет, `failed() == true` (ранний откат, решение R2).
    Crash,
    /// Не отвечает: процесса нет, но и `failed() == false` (откат по сроку `/health`).
    Hang,
}

/// Где тестовая служба ставит флаг прерывания помощника — как SIGTERM посреди шага.
#[derive(Clone, Copy, PartialEq)]
enum SignalAt {
    /// В остановке службы (до замены файлов).
    Stop,
    /// В запуске новой версии (файлы уже заменены).
    StartNew,
}

/// Тестовая служба: `zam-server serve` из каталога установки (рабочий каталог — он же,
/// относительный `data_dir` — как у службы); версия запускаемого — файл-спутник.
struct TestCtl {
    install: PathBuf,
    config: PathBuf,
    logs: PathBuf,
    new_start: NewStart,
    child: Mutex<Option<Child>>,
    crashed: AtomicBool,
    starts: AtomicUsize,
    stops: AtomicUsize,
    panic_on_stop: bool,
    /// Остановка и запуск отказывают (служба «не слушается»).
    fail_stop: bool,
    fail_start: bool,
    /// Первое обновление юнитов (после замены файлов) отказывает (M8.10 §11, D31).
    fail_refresh: bool,
    /// Вызовы `refresh_units`.
    refreshes: AtomicUsize,
    /// Действие посреди остановки службы, после отметки и до её итога (M8.10 §11, D31).
    on_stop: Option<Box<dyn Fn() + Send + Sync>>,
    /// Флаг прерывания помощника и шаг, на котором его поставить.
    signal: Option<(Arc<AtomicI32>, SignalAt)>,
    /// Версии по порядку запусков.
    started: Mutex<Vec<String>>,
    /// Отметки времени запусков (с версией) и остановок по порядку — замер фаз помощника.
    marks: Mutex<Vec<(Mark, Instant)>>,
}

/// Отметка тестовой службы: запуск версии или остановка.
#[derive(Clone, PartialEq)]
enum Mark {
    Start(String),
    Stop,
}

impl TestCtl {
    fn new(st: &Stand, new_start: NewStart) -> TestCtl {
        TestCtl {
            install: st.install.clone(),
            config: st.config.clone(),
            logs: st.root.clone(),
            new_start,
            child: Mutex::new(None),
            crashed: AtomicBool::new(false),
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            panic_on_stop: false,
            fail_stop: false,
            fail_start: false,
            fail_refresh: false,
            refreshes: AtomicUsize::new(0),
            on_stop: None,
            signal: None,
            started: Mutex::new(Vec::new()),
            marks: Mutex::new(Vec::new()),
        }
    }

    fn mark(&self, m: Mark) {
        self.marks.lock().unwrap().push((m, Instant::now()));
    }

    /// Фаза от первого запуска версии `ver` до первой остановки после него — начала отката
    /// (откат первым делом останавливает службу); `None` — запуска или остановки после него не
    /// было.
    fn start_to_stop(&self, ver: &str) -> Option<Duration> {
        let marks = self.marks.lock().unwrap();
        let i = marks
            .iter()
            .position(|(m, _)| *m == Mark::Start(ver.to_string()))?;
        let started = marks[i].1;
        marks[i + 1..]
            .iter()
            .find(|(m, _)| *m == Mark::Stop)
            .map(|(_, at)| at.duration_since(started))
    }

    /// Ставит флаг прерывания, если он задан на шаге `at`.
    fn raise(&self, at: SignalAt) {
        if let Some((flag, when)) = &self.signal
            && *when == at
        {
            flag.store(SIGTERM, Ordering::SeqCst);
        }
    }

    fn kill(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }
}

impl Drop for TestCtl {
    fn drop(&mut self) {
        self.kill();
    }
}

impl ServiceControl for TestCtl {
    fn stop(&self) -> Result<(), String> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.mark(Mark::Stop);
        if self.panic_on_stop {
            panic!("тестовая служба: сбой остановки");
        }
        if let Some(f) = &self.on_stop {
            f();
        }
        if self.fail_stop {
            return Err("тестовая служба: отказ остановки".into());
        }
        self.kill();
        self.crashed.store(false, Ordering::SeqCst);
        self.raise(SignalAt::Stop);
        Ok(())
    }

    fn start(&self) -> Result<(), String> {
        let n = self.starts.fetch_add(1, Ordering::SeqCst);
        let ver = std::fs::read_to_string(sidecar(&self.install))
            .unwrap_or_default()
            .trim()
            .to_string();
        self.started.lock().unwrap().push(ver.clone());
        self.mark(Mark::Start(ver.clone()));
        if self.fail_start {
            return Err("тестовая служба: отказ запуска".into());
        }
        if ver == NEW {
            self.raise(SignalAt::StartNew);
        }
        if ver == NEW && self.new_start != NewStart::Ok {
            self.crashed
                .store(self.new_start == NewStart::Crash, Ordering::SeqCst);
            return Ok(());
        }
        let log = std::fs::File::create(self.logs.join(format!("serve-{n}.log"))).unwrap();
        let mut cmd = Command::new(self.install.join(exe_name()));
        for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("ZAM_")) {
            cmd.env_remove(k);
        }
        let child = cmd
            .arg("serve")
            .arg("--config")
            .arg(&self.config)
            .current_dir(&self.install)
            .env("ZAM_WORKS__CHECK", "off")
            .env("ZAM_UPDATE__CHECK", "false")
            .env("ZAM_ADMIN_PASSWORD", "pw")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .spawn()
            .map_err(|e| e.to_string())?;
        *self.child.lock().unwrap() = Some(child);
        Ok(())
    }

    fn failed(&self) -> bool {
        if self.crashed.load(Ordering::SeqCst) {
            return true;
        }
        let mut c = self.child.lock().unwrap();
        c.as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
    }

    fn refresh_units(&self, _exe: &Path) -> Result<(), String> {
        let n = self.refreshes.fetch_add(1, Ordering::SeqCst);
        if self.fail_refresh && n == 0 {
            return Err("тестовая служба: юниты не записаны".into());
        }
        Ok(())
    }
}

/// Предел ожидания фонового хода шага в тестах: ход пишет `status.json` с `sync_all`.
const BEAT_WAIT: Duration = Duration::from_secs(10);

/// Опрашивает `done` раз в 15 мс до `limit`: условие выполнено — `true`.
fn poll(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    loop {
        if done() {
            return true;
        }
        if t.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Ждёт `/health` версии `ver` до `limit`.
fn wait_health(health: &dyn Fn(&Version) -> bool, ver: &str, limit: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < limit {
        if health(&v(ver)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

/// Кнопка «Обновить» до новой версии: копия прежних файлов, замена, запуск новой версии
/// тестовой службой, `/health` новой версии — `done`; задача сервера (`job`, `from`,
/// `started_at`) сохранена, запрос взят, загрузка удалена, конфигурация и данные не тронуты.
#[test]
fn apply_updates_files_and_reports_done() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW), release("0.0.33-m8.8")]);
    let st = Stand::new("done", &gh);
    let ctl = TestCtl::new(&st, NewStart::Ok);
    let health = st.health();
    // служба работает прежней версией
    ctl.start().unwrap();
    assert!(
        wait_health(&health, OLD, Duration::from_secs(60)),
        "прежний сервер не поднялся: {}",
        read(&st.root.join("serve-0.log"))
    );
    let config_before = read(&st.config);
    st.request(NEW, json!({}));

    let t = Instant::now();
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    eprintln!("обновление заняло {:?}", t.elapsed());
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Done, "{got:?}\n{log}");
    assert_eq!(
        (got.job.as_str(), got.from.as_str(), got.to.as_str()),
        ("job-1", OLD, NEW)
    );
    assert_eq!(got.started_at, "2026-12-03T10:00:00.000000Z");
    assert!(got.error.is_none(), "{got:?}");
    // имя копии перед обновлением помощник переносит до итога
    assert_eq!(got.backup.as_deref(), Some(BACKUP));
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
    assert!(!st.update_dir().join(job::REQUEST_FILE).exists());
    // файлы комплекта на месте, прочие не тронуты
    assert_eq!(read(&sidecar(&st.install)).trim(), NEW);
    assert_eq!(
        read(&st.install.join("README-install.md")),
        format!("readme {NEW}")
    );
    assert_eq!(
        read(&st.install.join("deploy").join("models.toml")),
        "models"
    );
    assert_eq!(read(&st.config), config_before);
    assert!(st.data.join("system.db").is_file());
    // копия прежних файлов — одна, загрузка и stage удалены
    let rb = st.work().join(format!("rollback-{OLD}"));
    assert_eq!(read(&sidecar(&rb)).trim(), OLD);
    assert_eq!(read(&rb.join("README-install.md")), "readme old");
    assert!(
        rb.join(zam_server::update::install::MANIFEST_FILE)
            .is_file()
    );
    assert!(!st.work().join(NEW).exists(), "загрузка не удалена");
    // служба: остановлена один раз, запущена новой версией; отвечает новой версией
    assert_eq!(ctl.stops(), 1);
    assert_eq!(*ctl.started.lock().unwrap(), vec![OLD, NEW]);
    assert!(health(&v(NEW)));
    // выпуск взят по тегу, оба файла скачаны
    let paths: Vec<String> = gh.requests().into_iter().map(|r| r.path).collect();
    assert!(
        paths.contains(&format!("/repos/{REPO}/releases/tags/v{NEW}")),
        "{paths:?}"
    );
    let archive = zam_server::update::releases::asset_name(&v(NEW), PLATFORM, "cpu");
    assert!(
        paths.contains(&format!("/dl/v{NEW}/{archive}")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&format!("/dl/v{NEW}/SHA256SUMS")),
        "{paths:?}"
    );
    for want in [
        "downloading",
        "verifying",
        "stopping",
        "installing",
        "starting",
        "done",
    ] {
        assert!(log.contains(want), "{want}:\n{log}");
    }
    ctl.kill();
}

/// Новая версия не поднимается: падает сразу (`failed`, ранний откат) — прежние файлы
/// возвращены, `rolled_back`, служба запущена дважды (новая, прежняя), прежняя отвечает; не
/// отвечает, но и не падает — откат по сроку `/health` (2 с).
///
/// Ранний откат меряется фазой «запуск новой версии → начало отката» (отметки тестовой службы:
/// откат первым делом останавливает службу), а не всем `apply::run_with_env`: загрузка, пробы и
/// распаковка под нагрузкой полного прогона идут десятки секунд. Срок `/health` падающей версии —
/// `CRASH_HEALTH_WAIT` (60 с): откат по сроку начался бы не раньше; порог фазы
/// `EARLY_ROLLBACK_MAX` (20 с) заметно меньше — в фазе одна проба `/health` (до 5 с) и запись хода.
#[test]
fn apply_rolls_back_when_new_version_unhealthy() {
    const CRASH_HEALTH_WAIT: Duration = Duration::from_secs(60);
    const EARLY_ROLLBACK_MAX: Duration = Duration::from_secs(20);
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    for (name, mode) in [("crash", NewStart::Crash), ("hang", NewStart::Hang)] {
        let st = Stand::new(&format!("rollback-{name}"), &gh);
        let ctl = TestCtl::new(&st, mode);
        let health = st.health();
        st.request(NEW, json!({}));
        let mut args = st.args(Source::Request);
        args.start_timeout = Some(if mode == NewStart::Crash {
            CRASH_HEALTH_WAIT
        } else {
            Duration::from_secs(2)
        });
        let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
        let log = read(&st.update_dir().join(job::LOG_FILE));
        assert_eq!(got.state, JobState::RolledBack, "{name}: {got:?}\n{log}");
        let err = got.error.clone().unwrap_or_default();
        if mode == NewStart::Crash {
            assert!(err.contains("упала"), "{name}: {err}");
            let phase = ctl
                .start_to_stop(NEW)
                .expect("запуск новой версии и остановка отката");
            assert!(
                phase < EARLY_ROLLBACK_MAX,
                "ранний откат: от запуска {NEW} до начала отката {phase:?} \
                 (срок /health {CRASH_HEALTH_WAIT:?})"
            );
        } else {
            assert!(err.contains("2 с"), "{name}: {err}");
        }
        assert_eq!(read(&sidecar(&st.install)).trim(), OLD, "{name}");
        assert_eq!(read(&st.install.join("README-install.md")), "readme old");
        assert!(
            !st.install.join("deploy").join("models.toml").exists(),
            "{name}"
        );
        assert_eq!(ctl.starts(), 2, "{name}");
        assert_eq!(*ctl.started.lock().unwrap(), vec![NEW, OLD], "{name}");
        assert!(wait_health(&health, OLD, Duration::from_secs(5)), "{name}");
        assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
        assert_eq!(got.backup.as_deref(), Some(BACKUP), "{name}");
        assert!(log.contains("rolling_back"), "{log}");
        ctl.kill();
    }
}

/// Из запроса — только версия: лишние поля не мешают и не используются; версия не новее
/// установленной — `failed`, ни один файл не тронут, GitHub не спрошен. Запрос без своей задачи
/// (итог прошлой задачи в `status.json`, нет `status.json`) удаляется без действий.
#[test]
fn apply_rejects_not_newer_and_ignores_extra_fields() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("not-newer", &gh);
    let ctl = TestCtl::new(&st, NewStart::Ok);
    let health = st.health();
    let extra = json!({
        "url": format!("{}/dl/evil/zam-server.zip", gh.api_url()),
        "api_url": "http://127.0.0.1:9",
        "sha256": "00".repeat(32),
        "install_dir": "/tmp/x",
    });
    for (ver, want) in [
        (OLD, "не новее"),
        ("0.0.32", "не новее"),
        ("abc", "не версия"),
    ] {
        st.request(ver, extra.clone());
        let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
        assert_eq!(got.state, JobState::Failed, "{ver}: {got:?}");
        assert_eq!(got.job, "job-1");
        assert_eq!(got.backup.as_deref(), Some(BACKUP), "{ver}");
        let e = got.error.clone().unwrap();
        assert!(e.contains(want), "{ver}: {e}");
        assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
        assert!(!st.update_dir().join(job::REQUEST_FILE).exists());
    }
    // консоль: --to не новее — тоже отказ
    let got = apply::run_with_env(&st.args(Source::To(v(OLD))), Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    assert_ne!(got.job, "job-1", "у консольной задачи — своя задача");
    assert!(got.error.unwrap().contains("не новее"));
    // ничего не тронуто, GitHub не спрошен, служба не трогалась
    assert_eq!(gh.count(), 0, "{:?}", gh.requests());
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!(read(&st.install.join("README-install.md")), "readme old");
    assert_eq!((ctl.starts(), ctl.stops()), (0, 0));

    // запрос без своей задачи: итог прошлой задачи — запрос удалён, итог не тронут, код 0
    let done = job::read_status(&st.update_dir()).unwrap();
    std::fs::write(
        st.update_dir().join(job::REQUEST_FILE),
        format!("{{\"version\": \"{NEW}\", \"requested_at\": \"x\", \"by\": \"webui\"}}"),
    )
    .unwrap();
    let out = apply::execute_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    assert!(matches!(out, Outcome::Idle(_)), "{out:?}");
    assert_eq!(out.exit_code(), 0);
    assert!(!st.update_dir().join(job::REQUEST_FILE).exists());
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), done);
    // запроса нет — тоже нечего делать
    let out = apply::execute_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    assert!(matches!(out, Outcome::Idle(_)), "{out:?}");
    // консольная задача при идущей задаче — отказ без записи
    let mut running = done.clone();
    running.state = JobState::Downloading;
    job::write_status(&st.update_dir(), &running).unwrap();
    let out = apply::execute_with_env(&st.args(Source::To(v(NEW))), Vec::new(), &ctl, &health);
    assert!(matches!(out, Outcome::Refused(_)), "{out:?}");
    assert_eq!(out.exit_code(), 1);
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), running);
    assert_eq!(gh.count(), 0);
}

/// Неверная сумма архива — `failed` до остановки службы (`stop` не вызван, файлы не тронуты,
/// загрузка удалена); адрес API `http://` не на петле — отказ до запроса.
#[test]
fn apply_bad_checksum_fails_before_stop() {
    let gh = FakeGithub::start();
    let name = zam_server::update::releases::asset_name(&v(NEW), PLATFORM, "cpu");
    let archive = bundle(NEW);
    let sums = format!("{}  {name}\n", sha256_hex(b"something else"));
    gh.set_releases(vec![
        FakeRelease::new(&format!("v{NEW}"))
            .asset(&name, archive)
            .asset("SHA256SUMS", sums),
    ]);
    let st = Stand::new("bad-sum", &gh);
    let ctl = TestCtl::new(&st, NewStart::Ok);
    let health = st.health();
    st.request(NEW, json!({}));
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    let e = got.error.unwrap();
    assert!(e.contains("SHA-256"), "{e}");
    assert_eq!((ctl.stops(), ctl.starts()), (0, 0));
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert!(!st.work().join(NEW).exists(), "загрузка не удалена");

    // http:// не на петле — отказ до любого запроса
    let st = Stand::with_api("bad-scheme", "http://example.invalid");
    let got = apply::run_with_env(&st.args(Source::To(v(NEW))), Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    assert!(got.error.unwrap().contains("https://"));
}

/// `--no-service`: сервер работает (замок каталога данных занят) — `failed` без замены файлов;
/// остановлен — файлы заменены, итог `done` без запуска (запускает человек).
#[test]
fn apply_no_service_requires_stopped_server() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("no-service", &gh);
    let ctl = NoService {
        data_dir: st.data.clone(),
    };
    let health = st.health();
    let mut args = st.args(Source::To(v(NEW)));
    args.no_service = true;
    let lock = zam_store::DataDir::open(&st.data).unwrap();
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    let e = got.error.unwrap();
    assert!(e.contains("остановите zam-server"), "{e}");
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!(
        job::read_status(&st.update_dir()).unwrap().state,
        JobState::Failed
    );
    drop(lock);

    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Done, "{got:?}");
    assert_eq!(read(&sidecar(&st.install)).trim(), NEW);
    assert!(
        got.message.unwrap_or_default().contains("запустите"),
        "итог без запуска сервера"
    );
}

/// Сбой внутри помощника (паника в остановке службы) — тоже итог: `failed` с причиной в
/// `status.json` и журнале, служба запущена снова, файлы не тронуты.
#[test]
fn apply_panic_ends_failed() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("panic", &gh);
    let mut ctl = TestCtl::new(&st, NewStart::Ok);
    ctl.panic_on_stop = true;
    let health = st.health();
    st.request(NEW, json!({}));
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    let e = got.error.clone().unwrap();
    assert!(e.contains("сбой остановки"), "{e}");
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
    assert_eq!(ctl.starts(), 1, "служба запущена снова");
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert!(read(&st.update_dir().join(job::LOG_FILE)).contains("сбой остановки"));
    ctl.kill();
}

/// Замок помощника занят (идёт другой помощник): запрос всё равно взят (путь-юнит не
/// перезапускал бы помощника), его задача — `failed` с причиной; консольная задача — отказ без
/// записи; GitHub не спрошен, служба не тронута.
#[test]
fn apply_busy_lock_fails_request() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("busy", &gh);
    let ctl = TestCtl::new(&st, NewStart::Ok);
    let health = st.health();
    st.request(NEW, json!({}));
    std::fs::create_dir_all(st.work()).unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(st.work().join(apply::LOCK_FILE))
        .unwrap();
    held.try_lock().unwrap();
    let out = apply::execute_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    let Outcome::Job(s) = &out else {
        panic!("{out:?}")
    };
    assert_eq!((s.state, s.job.as_str()), (JobState::Failed, "job-1"));
    let e = s.error.clone().unwrap_or_default();
    assert!(e.contains("уже работает"), "{e}");
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), *s);
    assert!(!st.update_dir().join(job::REQUEST_FILE).exists());
    let before = job::read_status(&st.update_dir()).unwrap();
    let out = apply::execute_with_env(&st.args(Source::To(v(NEW))), Vec::new(), &ctl, &health);
    assert!(matches!(out, Outcome::Refused(_)), "{out:?}");
    assert_eq!(out.exit_code(), 1);
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), before);
    assert_eq!(gh.count(), 0, "{:?}", gh.requests());
    assert_eq!((ctl.starts(), ctl.stops()), (0, 0));
    drop(held);
}

/// Статус задачи человеку (`update status`): шаг, версии, время, ошибка и журнал.
#[test]
fn status_text_for_human() {
    let s = JobStatus {
        job: "job-1".into(),
        from: OLD.into(),
        to: NEW.into(),
        state: JobState::RolledBack,
        started_at: "2026-12-03T10:00:00.000000Z".into(),
        updated_at: "2026-12-03T10:05:00.000000Z".into(),
        message: None,
        error: Some("новая версия не ответила\n\u{1b}[2Jподделка\u{202E}".into()),
        backup: Some(BACKUP.into()),
    };
    let log = Path::new("/var/lib/zam/update/update.log");
    let t = apply::status_text(Some(&s), log);
    for want in [
        "rolled_back",
        &format!("{OLD} → {NEW}"),
        "2026-12-03T10:00:00.000000Z",
        "2026-12-03T10:05:00.000000Z",
        "ошибка: новая версия не ответила[2Jподделка\n",
        &format!("копия перед обновлением: {BACKUP}"),
        "update.log",
        "job-1",
    ] {
        assert!(t.contains(want), "{want}:\n{t}");
    }
    // строки status.json — без управляющих символов и символов направления письма
    assert!(!t.contains('\u{1b}') && !t.contains('\u{202E}'), "{t}");
    assert!(apply::status_text(None, log).contains("не было"));
}

/// Сигнал остановки (S4) во время остановки службы, до замены файлов: помощник запускает службу
/// снова и пишет итог `failed` «прервано сигналом SIGTERM»; файлы не тронуты.
#[test]
fn apply_signal_before_replace_restarts_service() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("signal-stop", &gh);
    let flag = Arc::new(AtomicI32::new(0));
    let mut ctl = TestCtl::new(&st, NewStart::Ok);
    ctl.signal = Some((Arc::clone(&flag), SignalAt::Stop));
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.interrupt = Some(flag);
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Failed, "{got:?}\n{log}");
    let e = got.error.clone().unwrap();
    assert!(e.starts_with("прервано сигналом SIGTERM"), "{e}");
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
    assert_eq!(got.backup.as_deref(), Some(BACKUP));
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!(read(&st.install.join("README-install.md")), "readme old");
    // остановлена один раз, запущена снова прежней версией
    assert_eq!(ctl.stops(), 1);
    assert_eq!(*ctl.started.lock().unwrap(), vec![OLD]);
    ctl.kill();
}

/// M8.9 T11, раунд правок 1 (m5): сигнал остановки, пока помощник спрашивает выпуск на GitHub
/// (API отвечает 503 — круг повторов с паузами 2, 5 и 10 с), прерывает шаг сразу: запрос идёт в
/// своём потоке, флаг опрашивается раз в 0,5 с. Итог `failed` «прервано сигналом SIGTERM», служба
/// не тронута (ни остановки, ни запуска), файлы прежние.
#[test]
fn apply_signal_during_release_lookup() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    gh.set_override(Some(FakeReply {
        status: 503,
        headers: vec![("content-type".into(), "application/json".into())],
        body: br#"{"message":"try later"}"#.to_vec(),
    }));
    let st = Stand::new("signal-lookup", &gh);
    let flag = Arc::new(AtomicI32::new(0));
    let ctl = TestCtl::new(&st, NewStart::Ok);
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.interrupt = Some(Arc::clone(&flag));
    let (got, signalled, asked) = std::thread::scope(|s| {
        // сигнал — когда помощник уже спросил выпуск (первый ответ 503, дальше пауза 2 с)
        let raiser = s.spawn(|| {
            let t = Instant::now();
            while gh.count() == 0 && t.elapsed() < Duration::from_secs(120) {
                std::thread::sleep(Duration::from_millis(10));
            }
            flag.store(SIGTERM, Ordering::SeqCst);
            Instant::now()
        });
        let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
        // запросов к API к концу шага: без опроса сигнала помощник дождался бы всех четырёх
        let asked = gh.count();
        (got, raiser.join().unwrap(), asked)
    });
    let after_signal = signalled.elapsed();
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Failed, "{got:?}\n{log}");
    let e = got.error.clone().unwrap();
    assert!(e.starts_with("прервано сигналом SIGTERM"), "{e}");
    // без опроса шаг ждал бы весь круг повторов (17 с пауз и четыре запроса); время — от сигнала:
    // подготовка стенда под общим прогоном занимает десятки секунд
    assert!(asked < 4, "запросов к API: {asked}");
    assert!(after_signal < Duration::from_secs(10), "{after_signal:?}");
    assert_eq!(ctl.stops(), 0);
    assert!(ctl.started.lock().unwrap().is_empty());
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    ctl.kill();
}

/// Сигнал остановки (S4) после замены файлов (в запуске новой версии): тот же путь, что после
/// паники, — `rolling_back`, возврат по описи, запуск прежней версии и её `/health` (сам откат
/// сигналом не прерывается), итог `failed` «прервано сигналом SIGTERM» с заметкой отката. Путь
/// описи отката — в журнале шага `installing`.
#[test]
fn apply_signal_after_replace_rolls_back() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("signal-start", &gh);
    let flag = Arc::new(AtomicI32::new(0));
    let mut ctl = TestCtl::new(&st, NewStart::Hang);
    ctl.signal = Some((Arc::clone(&flag), SignalAt::StartNew));
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.interrupt = Some(flag);
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Failed, "{got:?}\n{log}");
    let e = got.error.clone().unwrap();
    assert!(e.starts_with("прервано сигналом SIGTERM"), "{e}");
    assert!(
        e.contains("прежние файлы возвращены, прежняя версия отвечает"),
        "{e}"
    );
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!(read(&st.install.join("README-install.md")), "readme old");
    assert!(!st.install.join("deploy").join("models.toml").exists());
    assert_eq!(*ctl.started.lock().unwrap(), vec![NEW, OLD]);
    assert!(wait_health(&health, OLD, Duration::from_secs(5)));
    let manifest = st
        .work()
        .join(format!("rollback-{OLD}"))
        .join(zam_server::update::install::MANIFEST_FILE);
    assert!(
        log.contains(&format!("опись отката — {}", manifest.display())),
        "{log}"
    );
    ctl.kill();
}

/// S10: служба не остановилась, а затем и не запустилась снова — оба сбоя в причине `failed`.
#[test]
fn apply_stop_and_restart_failures_both_reported() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("stop-start-fail", &gh);
    let mut ctl = TestCtl::new(&st, NewStart::Ok);
    ctl.fail_stop = true;
    ctl.fail_start = true;
    let health = st.health();
    st.request(NEW, json!({}));
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    assert_eq!(
        got.error.as_deref(),
        Some(
            "служба не остановлена: тестовая служба: отказ остановки; служба после этого не \
             запустилась: тестовая служба: отказ запуска"
        )
    );
    assert_eq!((ctl.stops(), ctl.starts()), (1, 1));
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
}

/// S14: откат баз после неудачного запуска — копии миграции этой задачи (`mtime` не раньше её
/// начала) отдаются `zam-server rollback --to v<N> --system v<M> --yes` новым бинарником; копия
/// прежней задачи (старый `mtime`) не учитывается. Мусорные копии `rollback` отвергает при
/// проверке — базы не откачены, файлы всё равно возвращены (`rolled_back` с заметкой).
#[test]
fn apply_rollback_runs_db_rollback_for_fresh_copies() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("rollback-dbs", &gh);
    let users = st.data.join("users");
    std::fs::create_dir_all(&users).unwrap();
    // начало задачи — часы помощника (M8.10 §9.2.2), а не `started_at` из `status.json`: копии
    // этой задачи появились бы после старта помощника — здесь `mtime` в будущем
    fresh_bak(&users.join("u1.db.bak-v7"));
    fresh_bak(&st.data.join("system.db.bak-v3"));
    // копия прежней задачи: старше начала этой задачи
    let old = users.join("u2.db.bak-v5");
    std::fs::write(&old, b"old").unwrap();
    let past = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(past)
        .unwrap();
    let ctl = TestCtl::new(&st, NewStart::Crash);
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.start_timeout = Some(Duration::from_secs(2));
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::RolledBack, "{got:?}\n{log}");
    assert!(
        log.contains("откат баз: zam-server rollback --to v7 --system v3"),
        "{log}"
    );
    let e = got.error.unwrap_or_default();
    assert!(
        e.contains("базы не откачены: откат баз: zam-server rollback --to v7 --system v3"),
        "{e}"
    );
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert!(wait_health(&health, OLD, Duration::from_secs(5)));
    ctl.kill();
}

/// S14 (Unix): команда отката баз — с `--config` помощника, номерами схем свежих копий и `--yes`,
/// рабочий каталог — каталог установки, от пользователя процесса (не root — без смены uid).
/// Копии этой задачи — `mtime` через час ([`fresh_bak`]); копия `u9.db.bak-v9`, записанная до
/// старта помощника, — копия прежней задачи (граница §9.2.2: `since` — часы помощника, а не
/// `started_at` из `status.json`): откат её не учитывает — `--to v7`, а не отказ «разных схем».
/// Дочернему откату — тот же слой `ZAM_*`, что помощнику: у скрипта ровно `ZAM_UPDATE__CHECK` слоя,
/// `ZAM_*` окружения теста (в CI — `ZAM_REQUIRE_ML`) нет (волна исправлений M8.10, рецензия A
/// Minor 1).
/// Новый «сервер» комплекта — сценарий `sh`: на `--version` называет версию (хвост — git-хэш,
/// как у настоящего сервера: иное `zam_core::version::parse` не принимает, D01 M8.10 §11), на
/// `rollback` записывает аргументы, uid/gid и рабочий каталог.
#[cfg(unix)]
#[test]
fn apply_db_rollback_command_line() {
    let gh = FakeGithub::start();
    let st_root = common::tmp("update-apply-rollback-argv-out");
    let out = st_root.join("rollback-call.txt");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n  --version) echo \"zam-server {NEW} (0123abcd)\" ;;\n  rollback) \
         {{ echo \"argv: $*\"; echo \"uid: $(id -u) gid: $(id -g)\"; echo \"cwd: $(pwd -P)\"; \
         echo \"zam: $(env | grep '^ZAM_' | sort | tr '\\n' ' ')\"; }} > '{}' ;;\nesac\n",
        out.display()
    );
    gh.set_releases(vec![
        FakeRelease::new(&format!("v{NEW}"))
            .bundle(PLATFORM, "cpu", bundle_with(NEW, script.into_bytes()))
            .with_sums(),
    ]);
    let st = Stand::new("rollback-argv", &gh);
    let users = st.data.join("users");
    std::fs::create_dir_all(&users).unwrap();
    // копия прежней задачи: до старта помощника
    std::fs::write(users.join("u9.db.bak-v9"), b"x").unwrap();
    fresh_bak(&users.join("u1.db.bak-v7"));
    fresh_bak(&st.data.join("system.db.bak-v3"));
    let ctl = TestCtl::new(&st, NewStart::Crash);
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.start_timeout = Some(Duration::from_secs(2));
    // слой помощника — он же у дочернего отката, вместо `ZAM_*` окружения теста
    let layer = vec![("ZAM_UPDATE__CHECK".to_string(), "false".to_string())];
    let got = apply::run_with_env(&args, layer, &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::RolledBack, "{got:?}\n{log}");
    assert!(
        log.contains("откат баз: zam-server rollback --to v7 --system v3: выполнен"),
        "{log}"
    );
    let call = read(&out);
    let id = |flag: &str| {
        let o = Command::new("id").arg(flag).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert!(
        call.contains(&format!(
            "argv: rollback --config {} --to v7 --system v3 --yes",
            st.config.display()
        )),
        "{call}"
    );
    assert!(
        call.contains(&format!("uid: {} gid: {}", id("-u"), id("-g"))),
        "{call}"
    );
    let cwd = std::fs::canonicalize(&st.install).unwrap();
    assert!(call.contains(&format!("cwd: {}", cwd.display())), "{call}");
    assert!(
        call.contains(
            "zam: ZAM_UPDATE__CHECK=false 
"
        ),
        "{call}"
    );
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    ctl.kill();
    remove_stand(&st_root);
}

/// Волна исправлений M8.10 (рецензия A Important 1, §9.2.1): откат помощника с повреждённой
/// копией прежнего файла (портится в остановке службы, с которой откат начинается) не трогает ни
/// базы, ни файлы и службу не запускает: итог `failed` с причиной «повреждена» и «служба не
/// запущена», прежняя версия не запускалась, файлы — новые, запись о намерении остаётся с шагом
/// `units`; доводка — код 1.
#[test]
fn apply_rollback_corrupt_copy_no_start() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("rollback-corrupt", &gh);
    let users = st.data.join("users");
    std::fs::create_dir_all(&users).unwrap();
    fresh_bak(&users.join("u1.db.bak-v7"));
    let mut ctl = TestCtl::new(&st, NewStart::Crash);
    {
        let (copy, version) = (
            st.rollback().join("README-install.md"),
            sidecar(&st.install),
        );
        // остановка после замены файлов (на месте новая версия) — начало отката
        ctl.on_stop = Some(Box::new(move || {
            if std::fs::read_to_string(&version).is_ok_and(|v| v.trim() == NEW) {
                std::fs::write(&copy, b"tampered").unwrap();
            }
        }));
    }
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.start_timeout = Some(Duration::from_secs(2));
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Failed, "{got:?}\n{log}");
    let e = got.error.clone().unwrap_or_default();
    assert!(
        e.contains("повреждена") && e.contains("служба не запущена"),
        "{e}"
    );
    assert!(!log.contains("откат баз: zam-server rollback"), "{log}");
    assert_eq!(
        *ctl.started.lock().unwrap(),
        vec![NEW],
        "прежняя версия не запускалась"
    );
    assert_eq!(read(&sidecar(&st.install)).trim(), NEW, "файлы не тронуты");
    let rec = match pending::read_pending(&st.work()) {
        pending::Read::Trusted(p) => p,
        other => panic!("{other:?}\n{log}"),
    };
    assert_eq!(rec.phase, Phase::Units);
    let out = st.recover(false);
    let (message, consistent) = recovered(&out);
    assert!(!consistent, "{message}");
    assert_eq!(out.exit_code(), 1);
    ctl.kill();
}

/// Волна исправлений M8.10 (рецензия A Important 1, п. 4): паника в остановке службы после
/// замены файлов — и снова в откате после неё (`abandon`): возврат по описи мог оборваться, итог
/// `failed` «сбой и при откате», служба не запущена, запись о намерении остаётся с шагом `units`;
/// доводка возвращает прежние файлы (код 0).
#[test]
fn apply_rollback_panic_marks_mixed() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("rollback-panic", &gh);
    let mut ctl = TestCtl::new(&st, NewStart::Crash);
    {
        let version = sidecar(&st.install);
        ctl.on_stop = Some(Box::new(move || {
            if std::fs::read_to_string(&version).is_ok_and(|v| v.trim() == NEW) {
                panic!("тестовая служба: сбой остановки в откате");
            }
        }));
    }
    let health = st.health();
    st.request(NEW, json!({}));
    let mut args = st.args(Source::Request);
    args.start_timeout = Some(Duration::from_secs(2));
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(
        got.state,
        JobState::Failed,
        "{got:?}
{log}"
    );
    let e = got.error.clone().unwrap_or_default();
    assert!(
        e.contains("сбой и при откате") && e.contains("служба не запущена"),
        "{e}"
    );
    assert_eq!(
        *ctl.started.lock().unwrap(),
        vec![NEW],
        "прежняя версия не запускалась"
    );
    let rec = match pending::read_pending(&st.work()) {
        pending::Read::Trusted(p) => p,
        other => panic!(
            "{other:?}
{log}"
        ),
    };
    assert_eq!(rec.phase, Phase::Units);
    let out = st.recover(false);
    let (message, consistent) = recovered(&out);
    assert!(
        consistent,
        "{message}
{}",
        st.log()
    );
    assert_eq!(out.exit_code(), 0);
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert!(!st.work().join(pending::PENDING_FILE).exists());
    ctl.kill();
}

/// M8.10 §11, D28: консольная задача (`--to`) после итога прошлой: первая запись перечитывает
/// `status.json` — итоговый не мешает, задача доводится до итога со своим id; идущая задача
/// сервера — отказ без записи. Окно «сервер начал задачу между ранней проверкой и первой записью»
/// (там идёт проба установленного сервера) у интеграционного теста без шва — его проверяет
/// модульный `update::apply::jobfile::tests::fresh_write_rereads_status`.
#[test]
fn console_fresh_rereads_final_status() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("console-fresh", &gh);
    let ctl = NoService {
        data_dir: st.data.clone(),
    };
    let health = st.health();
    let mut args = st.args(Source::To(v(NEW)));
    args.no_service = true;
    let old = JobStatus {
        job: "job-old".into(),
        from: "0.0.32".into(),
        to: OLD.into(),
        state: JobState::Failed,
        started_at: "2026-12-01T10:00:00.000000Z".into(),
        updated_at: "2026-12-01T10:05:00.000000Z".into(),
        message: None,
        error: Some("прошлая задача".into()),
        backup: None,
    };
    job::write_status(&st.update_dir(), &old).unwrap();
    let got = apply::run_with_env(&args, Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::Done, "{got:?}\n{log}");
    assert_ne!(got.job, "job-old");
    assert_eq!((got.from.as_str(), got.to.as_str()), (OLD, NEW));
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), got);
    assert!(!log.contains("перехвачена"), "{log}");

    // идёт задача сервера — консоль её не трогает
    let server = JobStatus {
        job: "job-srv".into(),
        state: JobState::Requested,
        error: None,
        ..old
    };
    job::write_status(&st.update_dir(), &server).unwrap();
    let mut again = st.args(Source::To(v("0.0.35")));
    again.no_service = true;
    let got = apply::run_with_env(&again, Vec::new(), &ctl, &health);
    assert_eq!(got.state, JobState::Failed, "{got:?}");
    assert!(got.error.unwrap().starts_with("обновление уже идёт"));
    assert_eq!(job::read_status(&st.update_dir()).unwrap(), server);
}

/// M8.10 §11, D31: (1) посреди шага (служба останавливается) сервер снял задачу и начал другую —
/// фоновый ход шага (`Beat`, период — тестовый шов `apply::BEAT_EVERY_MS`) замечает чужую задачу
/// и поверх неё не пишет; следующий шаг — отказ «работа прекращена», служба запущена снова,
/// файлы прежние. (2) Юниты службы после замены файлов не обновились — откат: прежние файлы,
/// прежняя версия запущена, итог `rolled_back` с причиной.
#[test]
fn foreign_job_mid_step_and_refresh_units_error() {
    // шов действует на все тесты бинарника (`cargo test` гоняет их параллельно в одном
    // процессе) — сброс и при падении теста (рецензия A, T3 Minor 10)
    struct Beat;
    impl Drop for Beat {
        fn drop(&mut self) {
            apply::BEAT_EVERY_MS.store(0, Ordering::SeqCst);
        }
    }
    apply::BEAT_EVERY_MS.store(20, Ordering::SeqCst);
    let _beat = Beat;
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);

    // (1) чужая задача посреди шага
    let st = Stand::new("foreign-mid", &gh);
    let mut ctl = TestCtl::new(&st, NewStart::Ok);
    let upd = st.update_dir();
    type Seen = (JobStatus, JobStatus, Option<JobStatus>, String);
    let seen: Arc<Mutex<Option<Seen>>> = Arc::new(Mutex::new(None));
    let other = JobStatus {
        job: "job-2".into(),
        from: OLD.into(),
        to: NEW.into(),
        state: JobState::Requested,
        started_at: "2026-12-03T10:30:00.000000Z".into(),
        updated_at: "2026-12-03T10:30:00.000000Z".into(),
        message: None,
        error: None,
        backup: None,
    };
    {
        let (upd, seen, other) = (upd.clone(), Arc::clone(&seen), other.clone());
        ctl.on_stop = Some(Box::new(move || {
            let log = || std::fs::read_to_string(upd.join(job::LOG_FILE)).unwrap_or_default();
            let own = job::read_status(&upd).unwrap();
            // свой ход: фоновый ход обновляет `updated_at` — ожидание по условию, не окном:
            // каждый ход пишет `status.json` с `sync_all`, на нагруженном раннере это дольше
            // фиксированных 200 мс (CI Linux на e54f73d6)
            let mut beaten = own.clone();
            poll(BEAT_WAIT, || {
                if let Some(s) = job::read_status(&upd) {
                    beaten = s;
                }
                beaten.updated_at != own.updated_at
            });
            // чужая задача — одна запись: ход сверяет и пишет под замком `status.json`, поверх
            // неё он не пишет и замечает её сам (раунд 1 рецензии T5, Minor 8)
            job::write_status(&upd, &other).unwrap();
            poll(BEAT_WAIT, || log().contains("перехвачена"));
            *seen.lock().unwrap() = Some((own, beaten, job::read_status(&upd), log()));
        }));
    }
    let health = st.health();
    st.request(NEW, json!({}));
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    let log = read(&upd.join(job::LOG_FILE));
    let (own, beaten, during, log_during) = seen.lock().unwrap().take().expect("остановка была");
    assert_eq!(own.state, JobState::Stopping, "{own:?}");
    assert_eq!(beaten.job, "job-1");
    assert_ne!(beaten.updated_at, own.updated_at, "фоновый ход шёл");
    assert_eq!(
        during.as_ref(),
        Some(&other),
        "фоновый ход не пишет поверх чужой задачи"
    );
    assert!(
        log_during.contains("перехвачена: в status.json другая задача job-2 (requested)"),
        "ход шага заметил чужую задачу сам: {log_during}"
    );
    assert_eq!(got.state, JobState::Failed, "{got:?}\n{log}");
    let e = got.error.unwrap();
    assert!(
        e.starts_with("работа прекращена: в status.json другая задача job-2"),
        "{e}"
    );
    assert_eq!(job::read_status(&upd), Some(other));
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!((ctl.stops(), ctl.starts()), (1, 1), "служба запущена снова");
    ctl.kill();

    // (2) юниты не обновились — откат
    let st = Stand::new("refresh-fail", &gh);
    let mut ctl = TestCtl::new(&st, NewStart::Ok);
    ctl.fail_refresh = true;
    let health = st.health();
    ctl.start().unwrap();
    assert!(
        wait_health(&health, OLD, Duration::from_secs(60)),
        "прежний сервер не поднялся: {}",
        read(&st.root.join("serve-0.log"))
    );
    st.request(NEW, json!({}));
    let got = apply::run_with_env(&st.args(Source::Request), Vec::new(), &ctl, &health);
    let log = read(&st.update_dir().join(job::LOG_FILE));
    assert_eq!(got.state, JobState::RolledBack, "{got:?}\n{log}");
    let e = got.error.clone().unwrap();
    assert!(
        e.starts_with("юниты службы не обновлены: тестовая служба: юниты не записаны"),
        "{e}"
    );
    assert_eq!(read(&sidecar(&st.install)).trim(), OLD);
    assert_eq!(read(&st.install.join("README-install.md")), "readme old");
    assert_eq!(
        ctl.refreshes.load(Ordering::SeqCst),
        2,
        "после замены и в откате"
    );
    assert_eq!(
        *ctl.started.lock().unwrap(),
        vec![OLD, OLD],
        "новая версия не запускалась"
    );
    assert!(health(&v(OLD)));
    ctl.kill();
}

// ---- M8.10 T5: запись о намерении `pending.json` и доводка `update apply --recover` ----

/// SHA-256 файлов каталога установки по относительному пути, без `data/` и `.update/` — сверка
/// «побайтно» (пустые каталоги не считаются).
fn tree(install: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if rel == Path::new("data") || rel == Path::new(".update") {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                walk(root, &p, out);
            } else {
                out.insert(rel, sha256_hex(&std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(install, install, &mut out);
    out
}

/// Сейчас — как пишет помощник (`pending.phase_at`, `started_at`).
fn now_ts() -> String {
    zam_store::time::fmt_ts(zam_store::time::now())
}

/// Запись о намерении задачи `job` [`OLD`] → [`NEW`] с шагом `phase`, начатой сейчас.
fn record(phase: Phase, job: &str) -> Pending {
    Pending {
        format: pending::PENDING_FORMAT,
        job: job.into(),
        from: OLD.into(),
        to: NEW.into(),
        phase,
        phase_at: now_ts(),
        started_at: now_ts(),
        boot_id: None,
        rollback_dir: format!("rollback-{OLD}"),
        service: None,
        user: None,
    }
}

/// `status.json` задачи `job` [`OLD`] → [`NEW`] в состоянии `state`.
fn job_status(job: &str, state: JobState) -> JobStatus {
    JobStatus {
        job: job.into(),
        from: OLD.into(),
        to: NEW.into(),
        state,
        started_at: "2026-12-03T10:00:00.000000Z".into(),
        updated_at: "2026-12-03T10:00:01.000000Z".into(),
        message: None,
        error: state.terminal().then(|| "снято сервером".to_string()),
        backup: None,
    }
}

impl Stand {
    /// Стенд без поддельного API (доводка в сеть не ходит).
    fn offline(name: &str) -> Stand {
        Self::with_api(name, "https://127.0.0.1:9")
    }

    fn rollback(&self) -> PathBuf {
        self.work().join(format!("rollback-{OLD}"))
    }

    /// Замена «как у помощника» без загрузки: маленький комплект [`NEW`] (exe — заглушка) поверх
    /// каталога установки с описью в `rollback-<OLD>`; итог — файлы после замены.
    fn replace_small(&self) -> BTreeMap<PathBuf, String> {
        self.replace_small_exe("new exe")
    }

    /// [`Self::replace_small`] с телом exe `exe`; Unix — exe исполняемый (сценарий `sh`).
    fn replace_small_exe(&self, exe: &str) -> BTreeMap<PathBuf, String> {
        let stage = self.root.join("stage-small");
        let files: Vec<PathBuf> = [
            (exe_name().to_string(), exe.to_string()),
            (format!("{}.test-version", exe_name()), NEW.to_string()),
            ("README-install.md".into(), format!("readme {NEW}")),
            ("deploy/models.toml".into(), "models".into()),
        ]
        .into_iter()
        .map(|(rel, body)| {
            let p = stage.join(&rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
            PathBuf::from(rel)
        })
        .collect();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let exe = stage.join(exe_name());
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        install::overlay(&stage, &files, &self.install, &self.rollback(), &|| false).unwrap();
        tree(&self.install)
    }

    /// `update apply --recover` в процессе теста (сервер не служба).
    fn recover(&self, force_rollback: bool) -> Outcome {
        let mut args = self.args(Source::Recover {
            restart: false,
            force_rollback,
        });
        args.no_service = true;
        let ctl = NoService {
            data_dir: self.data.clone(),
        };
        apply::execute_with_env(&args, Vec::new(), &ctl, &|_| false)
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.update_dir().join(job::LOG_FILE)).unwrap_or_default()
    }
}

/// Дочерний `zam-server update apply <args>` (exe пакета, каталог установки — стенда), окружение
/// без `ZAM_*` и `INVOCATION_ID`, плюс `extra`.
fn child_apply(st: &Stand, args: &[&str], extra: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_zam-server"));
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("ZAM_")) {
        cmd.env_remove(k);
    }
    cmd.env_remove("INVOCATION_ID")
        .args(["update", "apply", "--install-dir"])
        .arg(&st.install)
        .args(args)
        .envs(extra.iter().copied())
        .current_dir(&st.install)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn recovered(out: &Outcome) -> (&str, bool) {
    match out {
        Outcome::Recovered {
            message,
            consistent,
        } => (message.as_str(), *consistent),
        other => panic!("не доводка: {other:?}"),
    }
}

/// M8.10 §9.2.1–§9.2.3: помощник погиб посреди замены после k-го файла (k = 0..n, шов
/// `ZAM_TEST_UPDATE_CRASH=replacing:<k>` дочернего `update apply --to NEW --no-service`) —
/// запись `replacing` на месте, заменено ровно k файлов (exe — последним: до конца замены он
/// прежний), доводка возвращает каталог установки побайтно, задача — `failed`, запись удалена.
#[test]
fn crash_after_k_files_recovers_bytewise() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    // README-install.md, deploy/models.toml, файл-спутник, exe; exe комплекта — тот же отладочный
    // бинарник, его замена байты не меняет
    let n = 4;
    for k in 0..=n {
        let st = Stand::new(&format!("crash-{k}"), &gh);
        let before = tree(&st.install);
        let config = st.config.display().to_string();
        let out = child_apply(
            &st,
            &["--config", &config, "--to", NEW, "--no-service"],
            &[(apply::TEST_CRASH_ENV, &format!("replacing:{k}"))],
        );
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "k={k}: {:?}\n{err}", out.status);
        let rec = match pending::read_pending(&st.work()) {
            pending::Read::Trusted(p) => p,
            other => panic!("k={k}: {other:?}\n{err}"),
        };
        assert_eq!(rec.phase, Phase::Replacing, "k={k}");
        assert_eq!((rec.from.as_str(), rec.to.as_str()), (OLD, NEW));
        let mid = tree(&st.install);
        let changed = mid
            .iter()
            .filter(|(p, h)| before.get(*p) != Some(*h))
            .count();
        assert_eq!(changed, k.min(n - 1), "k={k}: {mid:?}");
        assert_eq!(
            mid.get(Path::new(exe_name())),
            before.get(Path::new(exe_name()))
        );
        let got = st.recover(false);
        let (message, consistent) = recovered(&got);
        assert!(consistent, "k={k}: {message}\n{}", st.log());
        assert!(message.contains("прежние файлы возвращены"), "{message}");
        assert_eq!(got.exit_code(), 0);
        assert_eq!(tree(&st.install), before, "k={k}");
        let s = job::read_status(&st.update_dir()).unwrap();
        assert_eq!(s.state, JobState::Failed, "k={k}: {s:?}");
        assert!(!st.work().join(pending::PENDING_FILE).exists(), "k={k}");
    }
}

/// §9.2.3, строка «`starting` / не итоговый»: откат баз новым бинарником (копии миграции не
/// раньше `pending.started_at`), возврат файлов побайтно; без `--restart` — `failed`. Unix:
/// «новый» exe — сценарий `sh`, откат баз им выполнен (аргументы — в файле). Windows: сценарий
/// exe не заменит — проверяется только командная строка, а запуск заглушки ожидаемо не удаётся
/// («базы не откачены»; рецензия A Minor 2).
#[test]
fn recover_in_starting_rolls_back_dbs() {
    let st = Stand::offline("recover-starting");
    let before = tree(&st.install);
    let out = st.root.join("recover-rollback-call.txt");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n  rollback) echo \"argv: $*\" > '{}' ;;\nesac\n",
        out.display()
    );
    let after = st.replace_small_exe(&script);
    assert_ne!(after, before);
    let users = st.data.join("users");
    std::fs::create_dir_all(&users).unwrap();
    fresh_bak(&users.join("u1.db.bak-v7"));
    fresh_bak(&st.data.join("system.db.bak-v3"));
    pending::write_pending(&st.work(), &record(Phase::Starting, "job-s")).unwrap();
    job::write_status(&st.update_dir(), &job_status("job-s", JobState::Starting)).unwrap();
    let got = st.recover(false);
    let log = st.log();
    let (message, consistent) = recovered(&got);
    assert!(consistent, "{message}\n{log}");
    let line = "откат баз: zam-server rollback --to v7 --system v3";
    if cfg!(unix) {
        assert!(log.contains(&format!("{line}: выполнен")), "{log}");
        let call = read(&out);
        assert!(
            call.contains(&format!(
                "argv: rollback --config {} --to v7 --system v3 --yes",
                st.config.display()
            )),
            "{call}"
        );
    } else {
        assert!(log.contains(line), "{log}");
        assert!(
            message.contains(&format!("базы не откачены: {line}")),
            "{message}"
        );
    }
    assert_eq!(tree(&st.install), before);
    let s = job::read_status(&st.update_dir()).unwrap();
    assert_eq!(
        (s.job.as_str(), s.state),
        ("job-s", JobState::Failed),
        "{s:?}"
    );
    assert!(
        s.error
            .unwrap_or_default()
            .contains("прежние файлы возвращены"),
        "{log}"
    );
    assert!(!st.work().join(pending::PENDING_FILE).exists());
}

/// Волна исправлений M8.10 (рецензия A Important 1, §9.2.1): доводка `starting` с повреждённой
/// копией прежнего файла — копии сверяются до отката баз: ни базы, ни файлы не тронуты, код 1,
/// запись остаётся с шагом `units`. Повторная доводка — только возврат файлов (снова код 1, отката
/// баз нет, а не «задача уже итоговая» с кодом 0); исправленная копия — файлы возвращены
/// побайтно без отката баз, код 0, запись удалена.
#[test]
fn recover_corrupt_copy_keeps_dbs_and_files() {
    let st = Stand::offline("recover-corrupt");
    let before = tree(&st.install);
    let after = st.replace_small();
    let users = st.data.join("users");
    std::fs::create_dir_all(&users).unwrap();
    fresh_bak(&users.join("u1.db.bak-v7"));
    let copy = st.rollback().join("README-install.md");
    let good = std::fs::read(&copy).unwrap();
    std::fs::write(&copy, b"tampered").unwrap();
    pending::write_pending(&st.work(), &record(Phase::Starting, "job-c")).unwrap();
    job::write_status(&st.update_dir(), &job_status("job-c", JobState::Starting)).unwrap();
    for round in 0..2 {
        let got = st.recover(false);
        let log = st.log();
        let (message, consistent) = recovered(&got);
        assert!(!consistent, "{round}: {message}\n{log}");
        assert_eq!(got.exit_code(), 1, "{round}");
        assert!(message.contains("повреждена"), "{round}: {message}");
        assert!(
            !log.contains("откат баз: zam-server rollback"),
            "{round}: {log}"
        );
        assert_eq!(tree(&st.install), after, "{round}");
        let rec = match pending::read_pending(&st.work()) {
            pending::Read::Trusted(p) => p,
            other => panic!("{round}: {other:?}"),
        };
        assert_eq!(rec.phase, Phase::Units, "{round}");
        let s = job::read_status(&st.update_dir()).unwrap();
        assert_eq!((s.job.as_str(), s.state), ("job-c", JobState::Failed));
    }
    std::fs::write(&copy, good).unwrap();
    let got = st.recover(false);
    let log = st.log();
    let (message, consistent) = recovered(&got);
    assert!(consistent, "{message}\n{log}");
    assert_eq!(got.exit_code(), 0);
    assert!(message.contains("прежние файлы возвращены"), "{message}");
    assert!(!log.contains("откат баз: zam-server rollback"), "{log}");
    assert_eq!(tree(&st.install), before);
    assert!(!st.work().join(pending::PENDING_FILE).exists());
}

/// Раунд 1 рецензии T5, Minor 1: опись есть, но не разобрана (порча носителя), — файлы установки
/// не согласованы: код 1, запись остаётся, ни один файл не тронут; шаг `units` без описи — тоже
/// (опись пишется до первой замены, на этом шаге файлы уже новые), а не «прервано до замены
/// файлов»; `replacing` без описи — замена не начиналась: «прервано до замены файлов», код 0.
#[test]
fn recover_manifest_missing_or_bad() {
    let st = Stand::offline("recover-manifest");
    let after = st.replace_small();
    let m = st.rollback().join(install::MANIFEST_FILE);
    std::fs::write(&m, b"{ not json").unwrap();
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-m")).unwrap();
    let got = st.recover(false);
    let (message, consistent) = recovered(&got);
    assert!(!consistent, "{message}");
    assert_eq!(got.exit_code(), 1);
    assert!(
        message.contains("опись отката") && message.contains("не разобрана"),
        "{message}"
    );
    assert_eq!(tree(&st.install), after);
    assert!(st.work().join(pending::PENDING_FILE).exists());
    // шаг `units` без описи
    std::fs::remove_file(&m).unwrap();
    pending::write_pending(&st.work(), &record(Phase::Units, "job-m")).unwrap();
    let got = st.recover(false);
    let (message, consistent) = recovered(&got);
    assert!(!consistent, "{message}");
    assert_eq!(got.exit_code(), 1);
    assert!(
        message.contains("не найдена") && !message.contains("прервано до замены файлов"),
        "{message}"
    );
    assert_eq!(tree(&st.install), after);
    assert!(st.work().join(pending::PENDING_FILE).exists());
    // `replacing` без описи: замена не начиналась
    let st = Stand::offline("recover-manifest-none");
    let before = tree(&st.install);
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-n")).unwrap();
    let got = st.recover(false);
    let (message, consistent) = recovered(&got);
    assert!(
        consistent && message.contains("прервано до замены файлов"),
        "{message}"
    );
    assert_eq!(got.exit_code(), 0);
    assert_eq!(tree(&st.install), before);
    assert!(!st.work().join(pending::PENDING_FILE).exists());
}

/// §9.2.4: замок помощника занят — «помощник работает», код 0, запись не тронута; замок
/// свободен — доводка (`stopping`: файлы не тронуты, итог `failed` в новом `status.json`).
#[test]
fn recover_lock_busy_does_nothing() {
    let st = Stand::offline("recover-busy");
    pending::write_pending(&st.work(), &record(Phase::Stopping, "job-b")).unwrap();
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(st.work().join(apply::LOCK_FILE))
        .unwrap();
    lock.try_lock().unwrap();
    let got = st.recover(false);
    assert!(
        matches!(&got, Outcome::Idle(why) if why.contains("помощник работает")),
        "{got:?}"
    );
    assert_eq!(got.exit_code(), 0);
    assert!(st.work().join(pending::PENDING_FILE).exists());
    assert!(job::read_status(&st.update_dir()).is_none());
    drop(lock);
    let got = st.recover(false);
    let (message, consistent) = recovered(&got);
    assert!(
        consistent && message.contains("прервано до замены файлов"),
        "{message}"
    );
    let s = job::read_status(&st.update_dir()).unwrap();
    assert_eq!((s.job.as_str(), s.state), ("job-b", JobState::Failed));
    assert!(!st.work().join(pending::PENDING_FILE).exists());
    // записи нет — делать нечего
    assert!(matches!(st.recover(false), Outcome::Idle(_)));
}

/// §9.2.3, защитная строка «`starting` / итоговый» (сервер снял задачу: новая версия могла
/// работать часы): новая версия остаётся, ERROR с командой `--force-rollback`, `status.json`
/// сервера не тронут, запись отложена; `--force-rollback` берёт её и откатывает.
#[test]
fn recover_terminal_keeps_new_version() {
    let st = Stand::offline("recover-terminal");
    let before = tree(&st.install);
    let after = st.replace_small();
    pending::write_pending(&st.work(), &record(Phase::Starting, "job-t")).unwrap();
    let server = job_status("job-t", JobState::Failed);
    job::write_status(&st.update_dir(), &server).unwrap();
    let got = st.recover(false);
    let (message, consistent) = recovered(&got);
    assert!(consistent, "{message}");
    assert!(message.contains("--recover --force-rollback"), "{message}");
    assert_eq!(got.exit_code(), 0);
    assert_eq!(tree(&st.install), after, "новая версия остаётся");
    assert_eq!(job::read_status(&st.update_dir()), Some(server));
    let log = st.log();
    assert!(
        log.contains("ошибка: ") && log.contains("--recover --force-rollback"),
        "{log}"
    );
    assert!(!st.work().join(pending::PENDING_FILE).exists());
    assert!(st.work().join(pending::HELD_FILE).exists());
    // повтор без ключа — делать нечего (запись отложена)
    assert!(matches!(st.recover(false), Outcome::Idle(_)));
    // вручную: --force-rollback
    let got = st.recover(true);
    let (message, consistent) = recovered(&got);
    assert!(
        consistent && message.contains("прежние файлы возвращены"),
        "{message}\n{}",
        st.log()
    );
    assert_eq!(tree(&st.install), before);
    assert!(!st.work().join(pending::HELD_FILE).exists());
    assert!(!st.work().join(pending::PENDING_FILE).exists());
    let s = job::read_status(&st.update_dir()).unwrap();
    assert_eq!((s.job.as_str(), s.state), ("job-t", JobState::Failed));
    assert!(
        s.error
            .unwrap_or_default()
            .contains("прежние файлы возвращены")
    );
}

/// §9.2.4: обычный `update apply --to`, взяв замок, сначала доводит запись прежней задачи
/// (возврат файлов: проба версии установленного сервера иначе упала бы на заглушке), затем
/// обновляет до `done`; записей не остаётся.
#[test]
fn ordinary_apply_recovers_pending_first() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![release(NEW)]);
    let st = Stand::new("recover-first", &gh);
    let before = tree(&st.install);
    st.replace_small();
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-old")).unwrap();
    let mut args = st.args(Source::To(v(NEW)));
    args.no_service = true;
    let ctl = NoService {
        data_dir: st.data.clone(),
    };
    let got = apply::execute_with_env(&args, Vec::new(), &ctl, &|_| false);
    let log = st.log();
    match &got {
        Outcome::Job(s) => assert_eq!(s.state, JobState::Done, "{s:?}\n{log}"),
        other => panic!("{other:?}\n{log}"),
    }
    assert!(log.contains("доводка задачи job-old"), "{log}");
    assert!(log.contains("прежние файлы возвращены"), "{log}");
    assert_eq!(read(&sidecar(&st.install)).trim(), NEW);
    assert_eq!(
        tree(&st.install).get(Path::new(exe_name())),
        before.get(Path::new(exe_name()))
    );
    assert!(!st.work().join(pending::PENDING_FILE).exists());
}

/// Review Focus 1 (§9.2.4, решение контроллера F3): код 1 у `--recover` — только если файлы
/// установки не согласованы (повреждённая копия; запись остаётся и не даёт службе стартовать);
/// нет записи, битая запись (отложена в `pending.json.bad`), занятый замок, нечитаемая
/// конфигурация — код 0.
#[test]
fn recover_exit_codes_never_block_start() {
    let st = Stand::offline("recover-codes");
    let config = st.config.display().to_string();
    let run = |config: &str| {
        let out = child_apply(&st, &["--config", config, "--no-service", "--recover"], &[]);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), err)
    };
    // записи нет
    assert_eq!(run(&config).0, Some(0));
    // битая запись (права те же, что у записи помощника)
    pending::write_pending(&st.work(), &record(Phase::Units, "job-c")).unwrap();
    std::fs::File::options()
        .write(true)
        .truncate(true)
        .open(st.work().join(pending::PENDING_FILE))
        .unwrap()
        .write_all(b"{ not json")
        .unwrap();
    let (code, err) = run(&config);
    assert_eq!(code, Some(0), "{err}");
    assert!(
        err.contains("ошибка: ") && err.contains("испорчена"),
        "{err}"
    );
    assert!(st.work().join(pending::BAD_FILE).exists());
    assert!(!st.work().join(pending::PENDING_FILE).exists());
    // замок занят
    pending::write_pending(&st.work(), &record(Phase::Stopping, "job-c")).unwrap();
    {
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(st.work().join(apply::LOCK_FILE))
            .unwrap();
        lock.try_lock().unwrap();
        assert_eq!(run(&config).0, Some(0));
        assert!(st.work().join(pending::PENDING_FILE).exists());
    }
    // конфигурация не читается
    let missing = st.root.join("нет-config.toml").display().to_string();
    let (code, err) = run(&missing);
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("ошибка: "), "{err}");
    // повреждённая копия — код 1, ни один файл не тронут, запись на месте
    std::fs::remove_file(st.work().join(pending::PENDING_FILE)).unwrap();
    let after = st.replace_small();
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-c")).unwrap();
    std::fs::write(st.rollback().join("README-install.md"), "испорчено").unwrap();
    let (code, err) = run(&config);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("повреждена"), "{err}");
    assert_eq!(tree(&st.install), after);
    assert!(st.work().join(pending::PENDING_FILE).exists());
}

/// Раунд 1 рецензии T5, Minor 5 (решение контроллера F3): запись о намерении не доверена (Linux —
/// запись группе и прочим, Windows — «Изменение» для «Пользователей»), — код 0, строка
/// «предупреждение:», запись не тронута.
#[test]
fn recover_untrusted_record_exit_0() {
    let st = Stand::offline("recover-untrusted");
    let path = st.work().join(pending::PENDING_FILE);
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-u")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    }
    #[cfg(windows)]
    {
        let me = zam_server::vault::acl::process_sid().unwrap();
        zam_server::vault::acl::protect(&path, &format!("D:P(A;;FA;;;{me})(A;;FA;;;BU)"), false)
            .unwrap();
    }
    let config = st.config.display().to_string();
    let out = child_apply(
        &st,
        &["--config", &config, "--no-service", "--recover"],
        &[],
    );
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(
        err.contains("предупреждение: ") && err.contains("не используется"),
        "{err}"
    );
    assert!(path.exists());
    assert!(job::read_status(&st.update_dir()).is_none());
}

/// Раунд 1 рецензии T5, Minor 5 (решение контроллера F3), раунд 2 (N1): Linux от root —
/// конфигурация с записью группе — отказ доверия до доводки: код 0, строка «ошибка:» с путём
/// конфигурации и причиной «доступен на запись группе или прочим», запись не тронута. Сам файл
/// `check_root_owned` проверяет первым (`Path::ancestors`), поэтому причина — конфигурация, даже
/// если каталоги пути стенда не принадлежат root (`sudo` в копии пользователя). Контроль — та же
/// конфигурация без записи группе доверие проходит: только если и каталоги пути принадлежат root
/// и закрыты на запись (копия root), иначе пропуск контроля с причиной. Только от root (CI — не
/// root: пропуск с сообщением; проверка — `sudo` на стенде).
#[cfg(unix)]
#[test]
fn recover_trust_refusal_exit_0_as_root() {
    // SAFETY: geteuid без аргументов и побочных эффектов
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("пропуск: отказ доверия помощника проверяется только от root");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    use zam_server::update::fsowner::check_root_owned;
    const TRUST: &str = "помощник обновления от root доверяет конфигурации";
    let st = Stand::offline("recover-trust");
    let mode = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m));
    for d in [&st.root, &st.install] {
        mode(d, 0o755).unwrap();
    }
    // exe стенда — своя копия root, а не ссылка на бинарник сборки (владелец — тот, кто собирал)
    let exe = st.install.join(exe_name());
    std::fs::remove_file(&exe).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_zam-server"), &exe).unwrap();
    mode(&exe, 0o755).unwrap();
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-r")).unwrap();
    let config = st.config.display().to_string();
    let run = || {
        let out = child_apply(
            &st,
            &["--config", &config, "--no-service", "--recover"],
            &[],
        );
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), err)
    };
    mode(&st.config, 0o664).unwrap();
    let (code, err) = run();
    assert_eq!(code, Some(0), "{err}");
    assert!(
        err.contains(&format!(
            "ошибка: {config} доступен на запись группе или прочим (права 664)"
        )) && err.contains(TRUST),
        "{err}"
    );
    assert!(st.work().join(pending::PENDING_FILE).exists());
    // контроль: без записи группе отказ (если будет — например, каталог данных root) уже не о
    // доверии; нужны каталоги пути root без записи группе и прочим
    match check_root_owned(Path::new(env!("CARGO_TARGET_TMPDIR"))) {
        Ok(()) => {
            mode(&st.config, 0o644).unwrap();
            let (code, err) = run();
            assert_eq!(code, Some(0), "{err}");
            assert!(!err.contains(TRUST), "{err}");
            assert!(st.work().join(pending::PENDING_FILE).exists());
        }
        Err(why) => eprintln!("пропуск контроля: каталоги пути стенда не доверены ({why})"),
    }
}

/// §9.2.6: `serve` из консоли при доверенной записи о намерении и свободном замке не стартует —
/// текст называет шаг и команду `--recover`.
#[test]
fn serve_refuses_while_pending() {
    let st = Stand::offline("serve-pending");
    pending::write_pending(&st.work(), &record(Phase::Replacing, "job-p")).unwrap();
    let mut cmd = Command::new(st.install.join(exe_name()));
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("ZAM_")) {
        cmd.env_remove(k);
    }
    let mut child = cmd
        .env_remove("INVOCATION_ID")
        .arg("serve")
        .arg("--config")
        .arg(&st.config)
        .current_dir(&st.install)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let t = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("serve не отказал за 60 с");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert!(!status.success(), "{err}");
    assert!(
        err.contains("прервано на шаге replacing") && err.contains("--recover"),
        "{err}"
    );
}
