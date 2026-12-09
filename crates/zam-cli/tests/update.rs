//! `zam update` (M8.9 §6.2) против настоящего `zam-server` в процессе тестов; неверная сумма и
//! её отсутствие — заглушка HTTP ([`stub`]), у настоящего сервера сумма всегда верна.
//!
//! Одна сборка играет «старую» и «новую» версию (решение R1 этапа): «установленная» копия
//! тестового `zam` лежит в своём каталоге (не `target/{debug,release}/` — иначе это сборка
//! разработчика), её версию задаёт файл-спутник `<копия>.test-version`; сервер и раздаваемый
//! бинарник — с настоящей версией сборки. Спутник остаётся рядом и после замены, поэтому замена
//! проверяется по содержимому файла (равно раздаваемому) и по `update.json`, а не по
//! `--version`. Копия отличается от раздаваемого хвостом-меткой после образа (exe с ним
//! запускается так же).
//!
//! Release: спутник версии, `ZAM_TEST_VERSION`, `ZAM_TEST_PROBE_VERSION` и
//! `ZAM_TEST_UPDATE_LOCK_WAIT_MS` читает только отладочная сборка (ловушка
//! i:01M9B4J4VCEEYA2K7ENREM9Q12) — все тесты файла на них опираются и в release пропускаются
//! (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z).
mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::OnceLock;

use serde_json::Value;
use zam_server::build;
use zam_server::config::ServerConfig;

/// Имя клиента ОС.
const EXE: &str = if cfg!(windows) { "zam.exe" } else { "zam" };
/// Загрузки рядом с клиентом (§6.2 п. 5: `zam.new.<pid>[.ready][.exe]`) в каталоге `dir`.
fn downloads(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("zam.new"))
        .collect()
}
/// Версия сборки: её сообщают сервер тестов и раздаваемый `zam` (без подмены).
const V: &str = env!("CARGO_PKG_VERSION");
/// Хвост «установленной» копии: она отличается от раздаваемого файла.
const MARK: &[u8] = b"\0zam-update-test-installed-copy";

/// Байты тестового `zam` (раздаёт сервер); не больше предела загрузки этой сборки
/// (`common::assert_downloadable`).
fn served() -> &'static [u8] {
    static B: OnceLock<Vec<u8>> = OnceLock::new();
    B.get_or_init(|| {
        let b = std::fs::read(env!("CARGO_BIN_EXE_zam")).unwrap();
        common::assert_downloadable(&b);
        b
    })
}

/// Каталог теста (`common::sandbox`): `w` — домашний каталог и cwd `zam`.
fn tmp(name: &str) -> PathBuf {
    common::sandbox("upd", name)
}

/// «Установленная» копия в каталоге `dir`: байты тестового `zam` с [`MARK`], на unix — права
/// `0755` (`fs::write` даёт `0666 & !umask`, без бита исполнения), версия — спутник `version`
/// (нет — настоящая версия сборки). Возвращает путь и байты копии.
fn install(dir: &Path, version: Option<&str>) -> (PathBuf, Vec<u8>) {
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join(EXE);
    let mut bytes = served().to_vec();
    bytes.extend_from_slice(MARK);
    std::fs::write(&exe, &bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    if let Some(v) = version {
        std::fs::write(sidecar(&exe), format!("{v}\n")).unwrap();
    }
    (exe, bytes)
}

/// Файл-спутник подмены версии `<exe>.test-version` (R1).
fn sidecar(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".test-version");
    PathBuf::from(s)
}

/// Сервер на 127.0.0.1:0 с раздачей `zam` из каталога `bundle` (копия тестового `zam` под
/// именем клиента своей ОС); адрес. Останавливается с рантаймом теста.
async fn start(name: &str, root: &Path) -> String {
    let bundle = root.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join(EXE), served()).unwrap();
    let mut cfg = ServerConfig {
        data_dir: tmp(&format!("{name}-data")),
        ..common::server_defaults()
    };
    cfg.server.downloads_dir = Some(bundle);
    let (app, _st, _rep) = build(cfg, Some("pw".into())).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    url
}

/// `<exe> update <args>` с домашним каталогом и cwd `home`, переменные — `env`.
///
/// Linux: копию exe тест записал сам, а соседний поток процесса тестов в это время мог запускать
/// дочерний процесс — тот наследует дескриптор записи до своего `exec`, и запуск копии получает
/// `ETXTBSY` (os error 26, rust-lang/rust#114554). Это проходит за миллисекунды: запуск
/// повторяется до 2 с.
async fn update(exe: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    update_in(exe, home, home, args, env).await
}

/// [`update`] с рабочим каталогом `cwd` (фоновый запуск хука — в каталоге проекта: туда его
/// строки `hooks.log`, M8.10 §11, D60).
async fn update_in(
    exe: &Path,
    home: &Path,
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Output {
    let mut c = common::zam_cmd_at(exe);
    c.arg("update")
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .current_dir(cwd);
    for (k, v) in env {
        c.env(k, v);
    }
    tokio::task::spawn_blocking(move || {
        let mut tries = 0;
        loop {
            match c.output() {
                Ok(o) => return o,
                Err(e) if cfg!(unix) && e.raw_os_error() == Some(26) && tries < 100 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => panic!("запуск {e}"),
            }
        }
    })
    .await
    .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `~/.zeroaimemory/update.json` домашнего каталога `home`.
fn record(home: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(home.join(".zeroaimemory").join("update.json")).ok()?;
    Some(serde_json::from_str(&text).unwrap())
}

/// Клиент не тронут: байты прежние, загрузки рядом нет, отложенной копии (Windows) нет.
fn untouched(exe: &Path, bytes: &[u8]) {
    assert!(std::fs::read(exe).unwrap() == bytes, "клиент изменён");
    let dir = exe.parent().unwrap();
    assert!(downloads(dir).is_empty(), "загрузка осталась");
    assert!(!dir.join("zam.old.exe").exists(), "клиент отложен");
}

/// Брошенные загрузки прерванных обновлений (все ОС): старше часа и свежая.
fn stale_download() -> String {
    format!("zam.new.1{}", std::env::consts::EXE_SUFFIX)
}
fn fresh_download() -> String {
    format!("zam.new.2{}", std::env::consts::EXE_SUFFIX)
}

/// Отложенные копии прошлого обновления рядом с клиентом (Windows), ручная копия человека
/// `zam.old` (Linux) и брошенные загрузки (старше часа и свежая) — до запуска `zam update`.
fn leftovers(dir: &Path) {
    for n in ["zam.old.exe", "zam.old-2.exe", "zam.old"] {
        std::fs::write(dir.join(n), b"left").unwrap();
    }
    std::fs::write(dir.join(fresh_download()), b"left").unwrap();
    let stale = dir.join(stale_download());
    std::fs::write(&stale, b"left").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600))
        .unwrap();
}

/// После `zam update`, дошедшего до сервера: Windows — отложенные копии удалены (§6.2 п. 6, «при
/// следующем `zam update`»); Linux — уборки нет вовсе, ручная копия `zam.old` цела.
fn leftovers_handled(dir: &Path) {
    if cfg!(windows) {
        assert!(!dir.join("zam.old.exe").exists(), "zam.old.exe не удалён");
        assert!(
            !dir.join("zam.old-2.exe").exists(),
            "zam.old-2.exe не удалён"
        );
    } else {
        for n in ["zam.old.exe", "zam.old-2.exe"] {
            std::fs::remove_file(dir.join(n)).unwrap();
        }
    }
    assert!(dir.join("zam.old").exists(), "ручная копия zam.old удалена");
    // брошенная загрузка старше часа удалена (все ОС), свежая — нет (может идти обновление
    // другого процесса)
    assert!(
        !dir.join(stale_download()).exists(),
        "старая загрузка не удалена"
    );
    std::fs::remove_file(dir.join(fresh_download())).expect("свежая загрузка удалена");
}

/// §6.2 п. 2: версия сервера не новее своей — «zam X актуален (сервер Y)», код 0, ничего не
/// загружается; клиент новее сервера не понижается. §6.2 п. 6: и такой запуск убирает
/// отложенные копии прошлого обновления (Windows).
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_up_to_date_and_client_newer() {
    let root = tmp("current");
    let url = start("current", &root).await;
    let (exe, bytes) = install(&root.join("inst"), None);
    let dir = exe.parent().unwrap();
    leftovers(dir);

    let o = update(&exe, &root, &["--url", &url], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), format!("zam {V} актуален (сервер {V})"));
    leftovers_handled(dir);
    untouched(&exe, &bytes);

    // клиент новее сервера (подмена версии процесса) — не понижается
    let o = update(
        &exe,
        &root,
        &["--url", &url],
        &[("ZAM_TEST_VERSION", "9.9.9")],
    )
    .await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), format!("zam 9.9.9 актуален (сервер {V})"));
    untouched(&exe, &bytes);
    assert!(
        record(&root).is_none(),
        "проверка без обновления — без update.json"
    );
}

/// §6.2 пп. 5–7: загрузка, сверка суммы и версии, замена работающего exe (Windows — прежний в
/// `zam.old.exe`), итог в `update.json`; `--background` — без вывода, `reported: false`;
/// `zam.old*.exe` прошлых обновлений удаляются следующим.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_replaces_exe_and_records() {
    let root = tmp("replace");
    let url = start("replace", &root).await;
    let (exe, old) = install(&root.join("inst"), Some("0.0.1"));

    let o = update(&exe, &root, &["--url", &url], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), format!("zam обновлён: 0.0.1 → {V}"));
    assert!(
        std::fs::read(&exe).unwrap() == served(),
        "клиент не заменён"
    );
    let dir = exe.parent().unwrap();
    assert!(downloads(dir).is_empty(), "{:?}", downloads(dir));
    if cfg!(windows) {
        assert!(std::fs::read(dir.join("zam.old.exe")).unwrap() == old);
    }
    let r = record(&root).expect("update.json");
    assert_eq!(r["from"], "0.0.1");
    assert_eq!(r["to"], V);
    assert_eq!(r["ok"], true);
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(r["reported"], true, "человек видел итог сам");
    assert!(
        zam_core::time::unix_secs(r["at"].as_str().unwrap()).is_some(),
        "{r}"
    );

    // спутник версии остался (0.0.1) — фоновый запуск обновляет снова; заодно убирает
    // отложенные копии прошлых обновлений (Windows)
    let stale = dir.join("zam.old-3.exe");
    std::fs::write(&stale, b"stale").unwrap();
    let o = update(&exe, &root, &["--url", &url, "--background"], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        o.stdout.is_empty() && o.stderr.is_empty(),
        "{}{}",
        out(&o),
        err(&o)
    );
    let r = record(&root).expect("update.json");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["reported"], false, "фоновый итог покажет хук");
    if cfg!(windows) {
        assert!(!stale.exists(), "zam.old-3.exe не удалён");
    }
    assert!(std::fs::read(&exe).unwrap() == served());
}

/// §6.2 п. 5: неверная версия загрузки (не новее своей), неверная сумма, сумма не сообщена,
/// файл больше предела загрузки (64 МиБ в выпуске, 256 МиБ в отладочной сборке —
/// `common::DOWNLOAD_MAX`) — старый `zam` не тронут, загрузка удалена, `update.json` `ok: false`
/// с причиной, код 1.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_keeps_old_on_bad_sum_or_version() {
    let root = tmp("bad");
    let url = start("bad", &root).await;

    // версия: загрузка сообщает 0.0.1 (подмена версии загрузки) — не новее клиента 0.0.1
    let (exe, bytes) = install(&root.join("inst"), Some("0.0.1"));
    let o = update(
        &exe,
        &root,
        &["--url", &url],
        &[("ZAM_TEST_PROBE_VERSION", "0.0.1")],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains(&format!("не удалось обновить zam до {V}")),
        "{}",
        err(&o)
    );
    assert!(err(&o).contains("не новее"), "{}", err(&o));
    untouched(&exe, &bytes);
    let r = record(&root).expect("update.json");
    assert_eq!(r["ok"], false);
    assert_eq!(r["from"], "0.0.1");
    assert_eq!(r["to"], V);
    assert!(r["error"].as_str().unwrap().contains("не новее"), "{r}");

    // сумма: заглушка сообщает не ту
    let body = b"not-a-zam-binary".to_vec();
    // больше предела — на 1 МиБ сверх зеркала: расхождение зеркала с настоящим пределом ловится
    // здесь (не откажет или причина с другим размером)
    let too_big = format!("больше {} МиБ", common::DOWNLOAD_MAX >> 20);
    let cases: [(Option<String>, Option<u64>, &str); 3] = [
        (Some("0".repeat(64)), None, "контрольная сумма"),
        (None, None, "сервер не сообщил контрольную сумму"),
        (
            Some("0".repeat(64)),
            Some(common::DOWNLOAD_MAX + (1 << 20)),
            &too_big,
        ),
    ];
    for (sha, len, want) in cases {
        let stub = stub(V, body.clone(), sha, len);
        let o = update(&exe, &root, &["--url", &stub], &[]).await;
        assert_eq!(o.status.code(), Some(1), "{want}: {}{}", out(&o), err(&o));
        assert!(err(&o).contains(want), "{want}: {}", err(&o));
        untouched(&exe, &bytes);
        let r = record(&root).expect("update.json");
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["error"].as_str().unwrap().contains(want), "{want}: {r}");
    }

    // фоновый сбой — код 0, без вывода, итог в update.json
    let stub = stub(V, body, None, None);
    let o = update(&exe, &root, &["--url", &stub, "--background"], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        o.stdout.is_empty() && o.stderr.is_empty(),
        "{}{}",
        out(&o),
        err(&o)
    );
    let r = record(&root).expect("update.json");
    assert_eq!(
        (r["ok"].clone(), r["reported"].clone()),
        (false.into(), false.into())
    );
    untouched(&exe, &bytes);
}

/// §6.2 п. 3: `zam` из `target/{debug,release}/` — сборка разработчика: отказ, код 1, ничего не
/// загружается; `--force` — обновить всё равно.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_refuses_dev_build_without_force() {
    let root = tmp("dev");
    let url = start("dev", &root).await;
    let (exe, bytes) = install(&root.join("target").join("debug"), Some("0.0.1"));

    let o = update(&exe, &root, &["--url", &url], &[]).await;
    assert_eq!(o.status.code(), Some(1), "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("сборка разработчика"), "{}", err(&o));
    assert!(err(&o).contains("--force"), "{}", err(&o));
    untouched(&exe, &bytes);
    assert!(record(&root).is_none());

    let o = update(&exe, &root, &["--url", &url, "--force"], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), format!("zam обновлён: 0.0.1 → {V}"));
    assert!(std::fs::read(&exe).unwrap() == served());
}

/// `--check` — только проверка (код 0): есть новая — «доступна Y: zam update»; `--json` —
/// итог JSON; ничего не загружается.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_check_only_json() {
    let root = tmp("check");
    let url = start("check", &root).await;
    let (exe, bytes) = install(&root.join("inst"), Some("0.0.1"));
    leftovers(exe.parent().unwrap());

    let o = update(&exe, &root, &["--url", &url, "--check"], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), format!("доступна {V}: zam update"));
    leftovers_handled(exe.parent().unwrap());

    let o = update(&exe, &root, &["--url", &url, "--check", "--json"], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["status"], "available", "{v}");
    assert_eq!(v["client"], "0.0.1");
    assert_eq!(v["server"], V);
    untouched(&exe, &bytes);

    let o = update(
        &exe,
        &root,
        &["--url", &url, "--check", "--json"],
        &[("ZAM_TEST_VERSION", V)],
    )
    .await;
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["status"], "up_to_date", "{v}");
    assert_eq!(v["client"], V);
    assert!(record(&root).is_none(), "проверка — без update.json");
    untouched(&exe, &bytes);
}

/// §6.2 п. 4: замок `~/.zeroaimemory/update.lock` занят — «обновление уже идёт», код 0, клиент
/// не тронут.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn update_busy_when_locked() {
    let root = tmp("busy");
    let url = start("busy", &root).await;
    let (exe, bytes) = install(&root.join("inst"), Some("0.0.1"));
    let dir = root.join(".zeroaimemory");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("update.lock"))
        .unwrap();
    lock.try_lock().unwrap();

    let o = update(&exe, &root, &["--url", &url], &[]).await;
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(out(&o).trim(), "обновление уже идёт");
    untouched(&exe, &bytes);
    drop(lock);
}

/// Занять замок обновления `~/.zeroaimemory/update.lock` домашнего каталога `home` (как идущее
/// обновление другого процесса).
fn hold_lock(home: &Path) -> std::fs::File {
    let dir = home.join(".zeroaimemory");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("update.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    lock
}

/// M8.10 §11, D60: `--background` ждёт занятый замок (в выпуске — 10 с; здесь срок подменён
/// `ZAM_TEST_UPDATE_LOCK_WAIT_MS`, только отладочная сборка). Не дождался — без вывода, код 0,
/// клиент и `update.json` не тронуты, строка в `hooks.log` проекта каталога запуска и снятая
/// отметка попытки на версию сервера (отметки других версий — на месте); каталог запуска без
/// памяти — строка в `~/.zeroaimemory/logs/hooks.log`, `.zeroaimemory/` в нём не появляется
/// (рецензия A, T12 Minor 8); замок освободился за срок — обновление идёт.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
async fn background_waits_lock_10s() {
    let root = tmp("bg-lock");
    let url = start("bg-lock", &root).await;
    let (exe, bytes) = install(&root.join("inst"), Some("0.0.1"));
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
    let attempts = root.join(".zeroaimemory").join("update-attempt.json");
    std::fs::create_dir_all(attempts.parent().unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        &attempts,
        serde_json::json!({"attempts": {V: now, "0.0.2": now}}).to_string(),
    )
    .unwrap();
    let args = ["--url", url.as_str(), "--background"];

    // замок занят дольше срока
    let lock = hold_lock(&root);
    let t = std::time::Instant::now();
    let o = update_in(
        &exe,
        &root,
        &repo,
        &args,
        &[("ZAM_TEST_UPDATE_LOCK_WAIT_MS", "300")],
    )
    .await;
    assert!(
        t.elapsed() >= std::time::Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        o.stdout.is_empty() && o.stderr.is_empty(),
        "{}{}",
        out(&o),
        err(&o)
    );
    untouched(&exe, &bytes);
    assert!(record(&root).is_none(), "обновления не было");
    let log = std::fs::read_to_string(repo.join(".zeroaimemory/logs/hooks.log")).unwrap();
    assert!(
        log.contains(" zam-update обновление zam: замок ")
            && log.contains(&format!(
                "занят дольше 300 мс — фоновое обновление до {V} не выполнено, отметка попытки \
                 снята"
            )),
        "{log}"
    );
    let left: Value = serde_json::from_str(&std::fs::read_to_string(&attempts).unwrap()).unwrap();
    assert_eq!(
        left,
        serde_json::json!({"attempts": {"0.0.2": now}}),
        "снята только отметка версии сервера"
    );

    // каталог без памяти: строка — в домашнем `hooks.log`
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let o = update_in(
        &exe,
        &root,
        &plain,
        &args,
        &[("ZAM_TEST_UPDATE_LOCK_WAIT_MS", "300")],
    )
    .await;
    assert!(o.status.success(), "{}", err(&o));
    assert!(!plain.join(".zeroaimemory").exists(), "вне проекта");
    let home_log =
        std::fs::read_to_string(root.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default();
    assert!(
        home_log.contains(&format!("фоновое обновление до {V} не выполнено")),
        "{home_log}"
    );

    // замок освобождается за срок — обновление идёт
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        drop(lock);
    });
    let o = update_in(
        &exe,
        &root,
        &repo,
        &args,
        &[("ZAM_TEST_UPDATE_LOCK_WAIT_MS", "30000")],
    )
    .await;
    release.join().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let r = record(&root).expect("update.json");
    assert_eq!(
        (r["ok"].clone(), r["reported"].clone()),
        (true.into(), false.into()),
        "{r}"
    );
    assert!(
        std::fs::read(&exe).unwrap() == served(),
        "клиент не заменён"
    );
}

/// Заглушка сервера обновления: `/api/v1/health` — версия `version`; `/downloads/zam/<платформа>`
/// — тело `body` с суммой `sha` (нет — без заголовка) и `Content-Length` `len` (нет — длина
/// тела; больше тела — соединение закрывается после тела). Адрес.
fn stub(version: &'static str, body: Vec<u8>, sha: Option<String>, len: Option<u64>) -> String {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let download = format!("/downloads/zam/{}", zam_core::version::PLATFORM);
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            let mut r = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            if r.read_line(&mut line).is_err() {
                continue;
            }
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                    break;
                }
            }
            let mut c = conn;
            let (status, extra, payload) = if path == "/api/v1/health" {
                let b = format!(r#"{{"status":"ok","version":"{version}"}}"#).into_bytes();
                (200, String::new(), b)
            } else if path == download {
                let mut h = String::new();
                if let Some(s) = &sha {
                    h.push_str(&format!("X-Zam-Sha256: {s}\r\n"));
                }
                (200, h, body.clone())
            } else {
                (404, String::new(), b"{}".to_vec())
            };
            let n = if path == download {
                len.unwrap_or(payload.len() as u64)
            } else {
                payload.len() as u64
            };
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\nX-Zam-Version: {version}\r\n{extra}Content-Length: {n}\r\nConnection: close\r\n\r\n"
            );
            let _ = c.write_all(&payload);
        }
    });
    url
}
