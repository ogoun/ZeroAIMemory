//! Проверка выпусков сервера (M8.9 §4, §9): выбор выпуска (черновики, prerelease, нет архива,
//! нет `SHA256SUMS`), имя комплекта, разбор `SHA256SUMS`, запрос к поддельному API GitHub
//! (`common::fake_github`): заголовки, `ETag`/304, лимит запросов, частота проверки по кнопке,
//! фоновая проверка и её остановка; команда `zam-server update check` и `--version` (процесс).
//!
//! Тесты проверки замораживают часы (`zam_store::time::freeze_now`): «не чаще раза в 60 с» и «не
//! раньше сброса лимита» считаются по `zam_store::time::now()`.
mod common;

use std::time::Duration;

use common::fake_github::{FakeGithub, FakeRelease, FakeReply, REPO};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use zam_core::version::{PLATFORM, TEST_VERSION_ENV, Version, parse};
use zam_server::ShutdownSignal;
use zam_server::config::UpdateSection;
use zam_server::update::checker::{CheckError, UpdateChecker};
use zam_server::update::releases::{
    self, Asset, Listing, Release, ReleasesError, asset_name, parse_sha256sums, pick,
};
use zam_store::time::freeze_now;

/// Версия «работающего» сервера в тестах.
const CUR: &str = "0.0.33-m8.9";

fn v(s: &str) -> Version {
    parse(s).unwrap_or_else(|| panic!("версия {s:?}"))
}

fn t0() -> Timestamp {
    "2026-12-03T10:00:00Z".parse().unwrap()
}

fn at(secs: i64) -> Timestamp {
    t0().checked_add(SignedDuration::from_secs(secs)).unwrap()
}

/// Выпуск с файлами `names` (размер 1, ссылка — любая).
fn rel(tag: &str, names: &[&str]) -> Release {
    Release {
        version: v(tag),
        tag: tag.to_string(),
        draft: false,
        prerelease: true,
        published_at: Some("2026-12-01T10:00:00Z".into()),
        html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
        notes: format!("Выпуск {tag}"),
        assets: names
            .iter()
            .map(|n| Asset {
                name: n.to_string(),
                size: 1,
                url: format!("https://example.org/{tag}/{n}"),
            })
            .collect(),
    }
}

/// Выпуск с комплектом платформы `platform` (`cpu`) и `SHA256SUMS`.
fn full(tag: &str, platform: &str) -> Release {
    let name = asset_name(&v(tag), platform, "cpu");
    rel(tag, &[&name, "SHA256SUMS"])
}

/// Паузы повторов запроса к GitHub и ожидание сброса лимита — миллисекунды вместо секунд
/// (тестовая точка общая для процесса; у всех тестов файла одинаковая).
fn fast_retries() {
    releases::test_hooks::set_second(Duration::from_millis(1));
}

/// Ответ API кодом `status` с текстом GitHub и заголовками `headers`.
fn status_reply(status: u16, headers: &[(&str, String)]) -> FakeReply {
    let mut h = vec![("content-type".to_string(), "application/json".to_string())];
    h.extend(headers.iter().map(|(k, v)| (k.to_string(), v.clone())));
    FakeReply {
        status,
        headers: h,
        body: br#"{"message":"try later"}"#.to_vec(),
    }
}

fn cfg(gh: &FakeGithub) -> UpdateSection {
    UpdateSection {
        api_url: gh.api_url(),
        repo: REPO.into(),
        ..UpdateSection::default()
    }
}

#[test]
fn pick_skips_drafts_and_older_takes_prerelease() {
    let p = "windows-x64";
    let mut draft = full("v0.0.40-m10", p);
    draft.draft = true;
    let list = vec![
        draft,
        full("v0.0.34-m9.1", p),
        full("v0.0.33-m8.9", p),
        full("v0.0.32-m8.8.3", p),
        full("v0.0.34-m9", p),
    ];
    let got = pick(&list, &v(CUR), p, "cpu");
    let a = got.available.expect("есть новее своей");
    // самая новая из не-черновиков, prerelease подходит, порядок списка не важен
    assert_eq!(a.version, v("0.0.34-m9.1"));
    assert!(a.prerelease);
    assert_eq!(got.newer_without_asset, None);
    // выпуск без `-pre` той же версии ядра старше prerelease
    let mut stable = full("v0.0.34", p);
    stable.prerelease = false;
    let mut with_stable = list.clone();
    with_stable.push(stable);
    let got = pick(&with_stable, &v(CUR), p, "cpu");
    assert_eq!(got.available.map(|r| r.version), Some(v("0.0.34")));
    // только черновик, своя и старые — обновления нет
    let got = pick(&list[..1], &v(CUR), p, "cpu");
    assert_eq!((got.available, got.newer_without_asset), (None, None));
    let got = pick(&list[2..4], &v(CUR), p, "cpu");
    assert_eq!((got.available, got.newer_without_asset), (None, None));
    assert_eq!(
        pick(&[], &v(CUR), p, "cpu").available.map(|r| r.version),
        None
    );
}

#[test]
fn pick_needs_asset_and_sums() {
    let win = |t: &str| asset_name(&v(t), "windows-x64", "cpu");
    let lin = |t: &str| asset_name(&v(t), "linux-x64", "cpu");
    let list = vec![
        // нет SHA256SUMS
        rel("v0.0.36", &[&win("v0.0.36"), &lin("v0.0.36")]),
        // нет архива windows
        rel("v0.0.35", &[&lin("v0.0.35"), "SHA256SUMS"]),
        rel("v0.0.34", &[&win("v0.0.34"), &lin("v0.0.34"), "SHA256SUMS"]),
    ];
    let got = pick(&list, &v(CUR), "windows-x64", "cpu");
    assert_eq!(got.available.map(|r| r.version), Some(v("0.0.34")));
    assert_eq!(got.newer_without_asset, Some(v("0.0.36")));
    let got = pick(&list, &v(CUR), "linux-x64", "cpu");
    assert_eq!(got.available.map(|r| r.version), Some(v("0.0.35")));
    assert_eq!(got.newer_without_asset, Some(v("0.0.36")));
    // архива gpu нет ни в одном выпуске
    let got = pick(&list, &v(CUR), "windows-x64", "gpu");
    assert_eq!(got.available, None);
    assert_eq!(got.newer_without_asset, Some(v("0.0.36")));
    // новее доступной ничего нет — строки «без комплекта» нет
    let got = pick(&list[2..], &v(CUR), "windows-x64", "cpu");
    assert_eq!(got.available.map(|r| r.version), Some(v("0.0.34")));
    assert_eq!(got.newer_without_asset, None);
    // выпуск без комплекта старше доступной — не показывается
    let list = vec![
        rel("v0.0.35", &[&win("v0.0.35"), "SHA256SUMS"]),
        rel("v0.0.34", &[&lin("v0.0.34"), "SHA256SUMS"]),
    ];
    let got = pick(&list, &v(CUR), "windows-x64", "cpu");
    assert_eq!(got.available.map(|r| r.version), Some(v("0.0.35")));
    assert_eq!(got.newer_without_asset, None);
}

#[test]
fn asset_name_by_platform() {
    assert_eq!(
        asset_name(&v("0.0.33-m8.9"), "windows-x64", "cpu"),
        "zam-server-0.0.33-m8.9-windows-x64-cpu.zip"
    );
    assert_eq!(
        asset_name(&v("v0.0.34"), "windows-x64", "gpu"),
        "zam-server-0.0.34-windows-x64-gpu.zip"
    );
    assert_eq!(
        asset_name(&v("0.0.33-m8.9 (abc123)"), "linux-x64", "gpu"),
        "zam-server-0.0.33-m8.9-linux-x64-gpu.tar.gz"
    );
    assert_eq!(
        asset_name(&v("0.0.33-m8.9"), "linux-x64", "cpu"),
        "zam-server-0.0.33-m8.9-linux-x64-cpu.tar.gz"
    );
}

#[test]
fn sha256sums_both_forms() {
    let a = "ab".repeat(32);
    let b = "0F".repeat(32);
    let text = format!(
        "\u{feff}{a}  zam-server-0.0.34-windows-x64-cpu.zip\r\n\
         {b} *zam-server-0.0.34-linux-x64-gpu.tar.gz\n\
         \n\
         не строка суммы\n\
         {short}  short.zip\n\
         {a}\n\
         {a}  имя с пробелом.zip\n\
         {bad}  bad.zip\n",
        short = "ab".repeat(31),
        bad = "zz".repeat(32),
    );
    let m = parse_sha256sums(&text);
    assert_eq!(m.len(), 3, "{m:?}");
    assert_eq!(m["zam-server-0.0.34-windows-x64-cpu.zip"], a);
    assert_eq!(m["zam-server-0.0.34-linux-x64-gpu.tar.gz"], "0f".repeat(32));
    assert_eq!(m["имя с пробелом.zip"], a);
}

/// Разбор ответа GitHub: тег не `v<версия>` пропускается, `body = null` — пустые заметки, заметки
/// — до 20 000 символов, ссылки файлов — как в ответе; выпуск по тегу; 404, не 2xx и тело больше
/// 4 МиБ — ошибки.
#[test]
fn list_parses_github_json() {
    fast_retries();
    let gh = FakeGithub::start();
    let long = "я".repeat(25_000);
    gh.set_releases(vec![
        FakeRelease::new("nightly").asset("x.zip", "x"),
        FakeRelease::new("0.0.35").asset("SHA256SUMS", "x"),
        FakeRelease::new("v0.0.34")
            .body(Some(&long))
            .asset("a.zip", "abc"),
        FakeRelease::new("v0.0.33-m8.9").body(None).draft(),
    ]);
    let api = gh.api_url();
    let Listing::Fresh { releases, etag } = releases::list(&api, REPO, None).unwrap() else {
        panic!("ожидался список");
    };
    assert!(etag.is_some_and(|e| !e.is_empty()));
    assert_eq!(releases.len(), 2, "{releases:?}");
    let r = &releases[0];
    assert_eq!(
        (r.version.clone(), r.tag.as_str()),
        (v("0.0.34"), "v0.0.34")
    );
    assert!(r.prerelease && !r.draft);
    assert_eq!(r.notes.chars().count(), 20_000);
    assert_eq!(r.published_at.as_deref(), Some("2026-12-01T10:00:00Z"));
    assert_eq!(
        r.html_url,
        format!("https://github.com/{REPO}/releases/tag/v0.0.34")
    );
    assert_eq!(
        r.assets,
        vec![Asset {
            name: "a.zip".into(),
            size: 3,
            url: gh.asset_url("v0.0.34", "a.zip"),
        }]
    );
    let d = &releases[1];
    assert!(d.draft && d.notes.is_empty() && d.published_at.is_none());
    // по тегу
    let one = releases::by_tag(&api, REPO, &v("0.0.34")).unwrap();
    assert_eq!(one.version, v("0.0.34"));
    assert_eq!(
        gh.last().path,
        format!("/repos/{REPO}/releases/tags/v0.0.34")
    );
    match releases::by_tag(&api, REPO, &v("0.0.99")) {
        Err(e @ ReleasesError::NoRelease { .. }) => assert_eq!(
            e.to_string(),
            "выпуска v0.0.99 на GitHub нет (код 404) — проверьте версию и [update] repo"
        ),
        other => panic!("ожидалась ошибка 404: {other:?}"),
    }
    // не 2xx (5xx — после трёх повторов)
    gh.set_override(Some(FakeReply {
        status: 500,
        headers: vec![("content-type".into(), "application/json".into())],
        body: br#"{"message":"Server Error"}"#.to_vec(),
    }));
    let before = gh.count();
    match releases::list(&api, REPO, None) {
        Err(ReleasesError::Status { code: 500, text }) => assert_eq!(text, "Server Error"),
        other => panic!("ожидалась ошибка 500: {other:?}"),
    }
    assert_eq!(gh.count() - before, 4, "запрос и три повтора");
    // тело больше 4 МиБ и не массив
    gh.set_override(Some(FakeReply {
        status: 200,
        headers: vec![],
        body: vec![b' '; (4 << 20) + 1],
    }));
    assert!(matches!(
        releases::list(&api, REPO, None),
        Err(ReleasesError::Invalid(_))
    ));
    gh.set_override(Some(FakeReply {
        status: 200,
        headers: vec![],
        body: br#"{"message":"not a list"}"#.to_vec(),
    }));
    assert!(matches!(
        releases::list(&api, REPO, None),
        Err(ReleasesError::Invalid(_))
    ));
}

/// Проверка по кнопке: запрос с заголовками §4, итог (§5.4); вторая проверка — с `If-None-Match`,
/// 304 сохраняет прежний итог; новый выпуск — новый `ETag` и новый итог.
#[tokio::test]
async fn check_now_lists_and_uses_etag() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.40-m10")
            .draft()
            .bundle(PLATFORM, "cpu", "d")
            .with_sums(),
        FakeRelease::new("v0.0.34-m9")
            .body(Some("## Что нового\nкнопка «Обновить»"))
            .bundle(PLATFORM, "cpu", b"zip-bytes".to_vec())
            .with_sums(),
        FakeRelease::new("v0.0.33-m8.9")
            .bundle(PLATFORM, "cpu", "x")
            .with_sums(),
    ]);
    let checker = UpdateChecker::new(&cfg(&gh), v(CUR), PLATFORM, "cpu");
    assert_eq!((checker.platform(), checker.flavor()), (PLATFORM, "cpu"));
    let before = checker.view();
    assert!(before.enabled && before.checked_at.is_none() && before.available.is_none());

    let first = {
        let _clock = freeze_now(t0());
        checker.check_now().await.unwrap()
    };
    assert_eq!(first.error, None);
    assert_eq!(first.checked_at, Some(t0()));
    let a = first.available.as_ref().expect("доступна 0.0.34-m9");
    assert_eq!(a.version, "0.0.34-m9");
    assert_eq!(a.notes, "## Что нового\nкнопка «Обновить»");
    assert_eq!(
        a.published_at,
        Some("2026-12-01T10:00:00Z".parse().unwrap())
    );
    assert_eq!(
        a.html_url,
        format!("https://github.com/{REPO}/releases/tag/v0.0.34-m9")
    );
    assert_eq!(a.asset.name, asset_name(&v("0.0.34-m9"), PLATFORM, "cpu"));
    assert_eq!(a.asset.size, 9);
    assert_eq!(first.newer_without_asset, None);
    // форма JSON (§5.4)
    let j = serde_json::to_value(&first).unwrap();
    let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "available",
            "checked_at",
            "enabled",
            "error",
            "newer_missing",
            "newer_without_asset",
            "next_at"
        ]
    );
    let mut akeys: Vec<&str> = j["available"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    akeys.sort_unstable();
    assert_eq!(
        akeys,
        ["asset", "html_url", "notes", "published_at", "version"]
    );
    assert_eq!(j["available"]["asset"]["size"], 9);
    // время публикации — в формате API, как `checked_at` (ревью T2)
    assert_eq!(
        j["available"]["published_at"],
        "2026-12-01T10:00:00.000000Z"
    );
    assert_eq!(j["checked_at"], "2026-12-03T10:00:00.000000Z");
    assert!(j["next_at"].is_null() && j["error"].is_null());

    assert_eq!(gh.count(), 1);
    let r = gh.last();
    assert_eq!(
        (r.method.as_str(), r.path.as_str()),
        (
            "GET",
            format!("/repos/{REPO}/releases?per_page=30").as_str()
        )
    );
    assert_eq!(r.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(r.header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(r.header("user-agent"), Some("zam-server"));
    assert_eq!(r.header("if-none-match"), None);
    assert_eq!(r.status, 200);

    // вторая проверка: If-None-Match, 304 — прежний итог, новое время
    let second = {
        let _clock = freeze_now(at(61));
        checker.check_now().await.unwrap()
    };
    assert_eq!(gh.count(), 2);
    let r = gh.last();
    assert!(r.header("if-none-match").is_some_and(|e| !e.is_empty()));
    assert_eq!(r.status, 304);
    assert_eq!(second.available, first.available);
    assert_eq!(second.error, None);
    assert_eq!(second.checked_at, Some(at(61)));

    // новый выпуск — тело и ETag другие: 200 и новый итог
    let mut list = vec![
        FakeRelease::new("v0.0.35")
            .stable()
            .bundle(PLATFORM, "cpu", "zzz")
            .with_sums(),
    ];
    list.push(
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", b"zip-bytes".to_vec())
            .with_sums(),
    );
    gh.set_releases(list);
    let third = {
        let _clock = freeze_now(at(122));
        checker.check_now().await.unwrap()
    };
    assert_eq!(gh.last().status, 200);
    assert_eq!(
        third.available.as_ref().map(|a| a.version.as_str()),
        Some("0.0.35")
    );
    assert_eq!(checker.view(), third);
}

/// Лимит GitHub (403/429 с `x-ratelimit-remaining: 0`): ошибка со временем сброса; до сброса
/// проверка в сеть не ходит; после — снова запрос; прежний итог при ошибке сохраняется.
#[tokio::test]
async fn check_rate_limited_reports_reset() {
    fast_retries();
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", "zip")
            .with_sums(),
    ]);
    let checker = UpdateChecker::new(&cfg(&gh), v(CUR), PLATFORM, "cpu");
    let reset = at(1800);
    gh.rate_limit(403, reset.as_second());
    let limited = {
        let _clock = freeze_now(t0());
        checker.check_now().await.unwrap()
    };
    assert_eq!((gh.count(), gh.last().status), (1, 403));
    let e = limited.error.clone().expect("ошибка лимита");
    assert!(e.contains("2026-12-03 10:30 UTC"), "{e}");
    assert!(limited.available.is_none());
    // до сброса — без запроса, ошибка та же
    let early = {
        let _clock = freeze_now(at(61));
        checker.check_now().await.unwrap()
    };
    assert_eq!(gh.count(), 1);
    assert_eq!(early.error, limited.error);
    // после сброса — запрос; лимит снят — итог
    gh.set_override(None);
    let after = {
        let _clock = freeze_now(at(1801));
        checker.check_now().await.unwrap()
    };
    assert_eq!(gh.count(), 2);
    assert_eq!(after.error, None);
    assert_eq!(
        after.available.as_ref().map(|a| a.version.as_str()),
        Some("0.0.34-m9")
    );
    // 429 с x-ratelimit-remaining: 0 — тоже лимит; прежний итог остаётся
    gh.rate_limit(429, at(5400).as_second());
    let again = {
        let _clock = freeze_now(at(1900));
        checker.check_now().await.unwrap()
    };
    assert_eq!((gh.count(), gh.last().status), (3, 429));
    let e = again.error.clone().expect("ошибка лимита");
    assert!(e.contains("2026-12-03 11:30 UTC"), "{e}");
    assert_eq!(again.available, after.available);
    // 429 без заголовков лимита (вторичный лимит без срока) — три повтора с паузами, затем
    // ошибка; следующая проверка — как обычно, через 60 с
    gh.set_override(Some(FakeReply {
        status: 429,
        headers: vec![],
        body: br#"{"message":"slow down"}"#.to_vec(),
    }));
    let plain = {
        let _clock = freeze_now(at(5401));
        checker.check_now().await.unwrap()
    };
    assert_eq!(gh.count(), 7);
    assert!(plain.error.is_some());
    gh.set_override(None);
    let ok = {
        let _clock = freeze_now(at(5462));
        checker.check_now().await.unwrap()
    };
    assert_eq!((gh.count(), ok.error), (8, None));
}

/// M8.9 T11: запрос к GitHub повторяется при 5xx и 429 без срока сброса (паузы 2, 5, 10 с; в
/// тесте — миллисекунды), до трёх повторов; лимит (403/429) со сбросом не дальше 60 с — пауза до
/// сброса и повтор, дальше — ошибка сразу, без повтора; 4xx — без повтора.
#[test]
fn list_retries_transient_failures() {
    fast_retries();
    assert_eq!(releases::TIMEOUT, Duration::from_secs(60));
    assert_eq!(
        releases::RETRY_PAUSES,
        [
            Duration::from_secs(2),
            Duration::from_secs(5),
            Duration::from_secs(10)
        ]
    );
    let gh = FakeGithub::start();
    gh.set_releases(vec![FakeRelease::new("v0.0.34").asset("a.zip", "abc")]);
    let api = gh.api_url();
    let fresh = |r: Result<Listing, ReleasesError>| match r {
        Ok(Listing::Fresh { releases, .. }) => releases.len(),
        other => panic!("ожидался список: {other:?}"),
    };
    // 503, затем 200
    gh.push_reply(status_reply(503, &[]));
    assert_eq!(fresh(releases::list(&api, REPO, None)), 1);
    assert_eq!(gh.count(), 2);
    // 502, 429 без срока, 500 — три повтора, затем 200
    for s in [502, 429, 500] {
        gh.push_reply(status_reply(s, &[]));
    }
    assert_eq!(fresh(releases::list(&api, REPO, None)), 1);
    assert_eq!(gh.count(), 6);
    // Сброс предела сверяется с часами сервера (`zam_store::time::now`), а их замораживают и
    // другие тесты файла, идущие параллельно: часы замораживаются здесь тоже — блокировка
    // заморозки общая, и время сброса считается от известного момента.
    let t = Timestamp::now();
    let _clock = freeze_now(t);
    // лимит со сбросом через 30 с (`x-ratelimit-reset`) и `retry-after: 20` — пауза и повтор
    let reset = t.as_second() + 30;
    gh.push_reply(status_reply(
        403,
        &[
            ("x-ratelimit-remaining", "0".into()),
            ("x-ratelimit-reset", reset.to_string()),
        ],
    ));
    gh.push_reply(status_reply(429, &[("retry-after", "20".into())]));
    assert_eq!(fresh(releases::list(&api, REPO, None)), 1);
    assert_eq!(gh.count(), 9);
    // сброс через час — ошибка сразу
    let reset = t.as_second() + 3600;
    gh.push_reply(status_reply(
        403,
        &[
            ("x-ratelimit-remaining", "0".into()),
            ("x-ratelimit-reset", reset.to_string()),
        ],
    ));
    assert!(matches!(
        releases::list(&api, REPO, None),
        Err(ReleasesError::RateLimited { reset_at: Some(r) }) if r == reset
    ));
    assert_eq!(gh.count(), 10);
    // 404 и 403 без признаков лимита — без повтора
    for s in [404, 403] {
        gh.push_reply(status_reply(s, &[]));
        assert!(matches!(
            releases::list(&api, REPO, None),
            Err(ReleasesError::Status { code, .. }) if code == s
        ));
    }
    assert_eq!(gh.count(), 12);
    // сеть: сервер закрыт — три повтора и ошибка
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    assert!(matches!(
        releases::list(&closed, REPO, None),
        Err(ReleasesError::Net(_))
    ));
}

/// M8.9 T11, раунд правок 1 (m5): круг повторов — не дольше потолка. GitHub принимает соединение
/// и молчит: попытка урезана остатком круга (2 с вместо 60 с), после неё повтора нет — пауза и
/// попытка в остаток не помещаются; одно соединение. Потолки — 5 мин и 50 с (у «Проверить сейчас»).
#[test]
fn list_round_capped() {
    assert_eq!(releases::ROUND_MAX, Duration::from_secs(300));
    assert_eq!(releases::ROUND_MANUAL, Duration::from_secs(50));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    l.set_nonblocking(true).unwrap();
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&accepted);
    // соединения держатся открытыми без ответа 15 с, затем поток уходит
    let hold = std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let mut open = Vec::new();
        while t.elapsed() < Duration::from_secs(15) {
            match l.accept() {
                Ok((s, _)) => {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    open.push(s);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    let t = std::time::Instant::now();
    let r = releases::list_within(
        &format!("http://{addr}"),
        REPO,
        None,
        Duration::from_secs(2),
    );
    let took = t.elapsed();
    assert!(matches!(r, Err(ReleasesError::Net(_))), "{r:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    hold.join().unwrap();
}

/// M8.10 §11, D03: сброс лимита GitHub дальше часа от ответа (`x-ratelimit-reset` через 5 ч —
/// зеркало с неверными часами) ждётся не дольше часа: время в ошибке — через час, до него
/// проверки в сеть не ходят, после — ходят.
#[tokio::test]
async fn rate_reset_capped_to_hour() {
    fast_retries();
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", "zip")
            .with_sums(),
    ]);
    let checker = UpdateChecker::new(&cfg(&gh), v(CUR), PLATFORM, "cpu");
    gh.rate_limit(403, at(5 * 3600).as_second());
    let limited = {
        let _clock = freeze_now(t0());
        checker.check_now().await.unwrap()
    };
    let e = limited.error.expect("ошибка лимита");
    assert!(
        e.contains("2026-12-03 11:00 UTC"),
        "через час, а не через 5 ч: {e}"
    );
    // до часа — без запроса (следующая попытка — не раньше чем через 60 с)
    {
        let _clock = freeze_now(at(3500));
        checker.check_now().await.unwrap();
    }
    assert_eq!(gh.count(), 1);
    gh.set_override(None);
    let after = {
        let _clock = freeze_now(at(3600));
        checker.check_now().await.unwrap()
    };
    assert_eq!((gh.count(), after.error), (2, None));
}

/// M8.10 §11, D03: прокси из окружения (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`) — мёртвый порт;
/// запрос к API на петле идёт мимо него (`zam-server update check`, процесс: окружение — только
/// его).
#[test]
fn check_bypasses_dead_https_proxy() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", "zip")
            .with_sums(),
    ]);
    let dir = common::tmp("update-dead-proxy");
    let conf = dir.join("config.toml");
    std::fs::write(
        &conf,
        format!(
            "data_dir = '{}'\n\n[update]\napi_url = \"{}\"\n",
            dir.join("data").display(),
            gh.api_url()
        ),
    )
    .unwrap();
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let mut c = common::process::command();
    c.args(["update", "check", "--json", "--config"])
        .arg(&conf)
        .env(TEST_VERSION_ENV, CUR);
    for k in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        c.env(k, &dead);
    }
    for k in ["NO_PROXY", "no_proxy"] {
        c.env_remove(k);
    }
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(j["available"]["version"], "0.0.34-m9", "{j}");
    assert_eq!(gh.count(), 1);
}

/// Проверка по кнопке не чаще раза в 60 с (`CheckError::TooSoon`, в API — 429); выключенная
/// `[update] check = false` — `CheckError::Disabled` без запроса.
#[tokio::test]
async fn check_now_too_soon() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![FakeRelease::new("v0.0.34-m9")]);
    let checker = UpdateChecker::new(&cfg(&gh), v(CUR), PLATFORM, "cpu");
    {
        let _clock = freeze_now(t0());
        let view = checker.check_now().await.unwrap();
        // выпуск без комплекта платформы — строка «вышла X, комплекта нет»
        assert_eq!(view.available, None);
        assert_eq!(view.newer_without_asset.as_deref(), Some("0.0.34-m9"));
        assert_eq!(view.newer_missing, Some("no_asset"));
    }
    {
        let _clock = freeze_now(at(59));
        assert!(matches!(
            checker.check_now().await,
            Err(CheckError::TooSoon { .. })
        ));
    }
    assert_eq!(gh.count(), 1);
    {
        let _clock = freeze_now(at(60));
        assert!(checker.check_now().await.is_ok());
    }
    assert_eq!(gh.count(), 2);
    // часы ушли назад (перевод системного времени) — проверка не блокируется
    {
        let _clock = freeze_now(at(-3600));
        assert!(checker.check_now().await.is_ok());
    }
    assert_eq!(gh.count(), 3);

    let off = UpdateChecker::new(
        &UpdateSection {
            check: false,
            ..cfg(&gh)
        },
        v(CUR),
        PLATFORM,
        "cpu",
    );
    assert!(matches!(off.check_now().await, Err(CheckError::Disabled)));
    assert!(!off.view().enabled);
    assert_eq!(gh.count(), 3);
}

/// Версия работающего сервера не разбирается (подмена отладочной сборки — любой текст): проверка
/// — ошибка без запроса и без паники.
#[tokio::test]
async fn own_version_unparsable_is_check_error() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", "zip")
            .with_sums(),
    ]);
    let checker = UpdateChecker::for_running(&cfg(&gh), "сборка разработчика", PLATFORM, Ok("cpu"));
    let view = checker.check_now().await.unwrap();
    let e = view.error.expect("ошибка версии");
    assert!(e.contains("сборка разработчика"), "{e}");
    assert!(view.available.is_none());
    assert_eq!(gh.count(), 0);
}

/// Фоновая проверка: первая — через 2 мин после старта (старт её не ждёт и в сеть сразу не ходит),
/// останавливается общим сигналом остановки сервера; выключенная — не запускается.
#[tokio::test]
async fn background_first_check_later_and_stops() {
    let gh = FakeGithub::start();
    let checker = UpdateChecker::new(&cfg(&gh), v(CUR), PLATFORM, "cpu");
    let stop = ShutdownSignal::new();
    {
        let _clock = freeze_now(t0());
        checker.start(stop.clone());
        let t = std::time::Instant::now();
        while checker.view().next_at.is_none() && t.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(checker.view().next_at, Some(at(120)));
    }
    assert_eq!(gh.count(), 0);
    stop.trigger(zam_server::StopSource::Signal);
    tokio::time::timeout(Duration::from_secs(5), checker.stop())
        .await
        .expect("фоновая проверка остановилась");
    assert_eq!(checker.view().next_at, None);
    assert_eq!(gh.count(), 0);

    let off = UpdateChecker::new(
        &UpdateSection {
            check: false,
            ..cfg(&gh)
        },
        v(CUR),
        PLATFORM,
        "cpu",
    );
    off.start(ShutdownSignal::new());
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(off.view().next_at, None);
    off.stop().await;
}

/// `zam-server update check` (процесс): версия — подмена отладочной сборки `ZAM_TEST_VERSION`
/// (переменная — не ключ конфигурации, решение R1), `[update]` — из файла и `ZAM_UPDATE__*`;
/// `--json` — итог §5.4, текст — текущая и доступная; ошибка проверки и выключенная проверка —
/// код 1. `--version` — `zam-server <версия> (<git-хэш>)` той же версии.
#[test]
fn cli_update_check_and_version() {
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new("v0.0.34-m9")
            .bundle(PLATFORM, "cpu", "zip")
            .with_sums(),
    ]);
    let dir = common::tmp("update-cli");
    let conf = dir.join("config.toml");
    std::fs::write(
        &conf,
        format!(
            "data_dir = '{}'\n\n[update]\napi_url = \"{}\"\n",
            dir.join("data").display(),
            gh.api_url()
        ),
    )
    .unwrap();
    let run = |args: &[&str], env: &[(&str, &str)]| {
        let mut c = common::process::command();
        c.args(args)
            .arg("--config")
            .arg(&conf)
            .env(TEST_VERSION_ENV, CUR);
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    };
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();

    let o = run(&["update", "check", "--json"], &[]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(j["available"]["version"], "0.0.34-m9", "{j}");
    assert_eq!(
        j["available"]["asset"]["name"],
        asset_name(&v("0.0.34-m9"), PLATFORM, "cpu")
    );
    assert!(j["error"].is_null() && j["enabled"] == true, "{j}");
    assert_eq!(gh.count(), 1);

    let o = run(&["update", "check"], &[]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    assert!(
        out.contains(&format!("текущая версия: {CUR} ({PLATFORM}, cpu)")),
        "{out}"
    );
    assert!(out.contains("доступна: 0.0.34-m9"), "{out}");

    // API недоступен — ошибка в выводе, код 1
    let o = run(
        &["update", "check"],
        &[("ZAM_UPDATE__API_URL", "http://127.0.0.1:9")],
    );
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(
        text(&o.stdout).contains("ошибка: нет связи с GitHub: "),
        "{}",
        text(&o.stdout)
    );
    // выключена — в сеть не ходит, код 1
    let before = gh.count();
    let o = run(&["update", "check"], &[("ZAM_UPDATE__CHECK", "false")]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("check = false"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(gh.count(), before);

    // --version: подменённая версия и git-хэш; без подмены — версия пакета
    let o = common::process::command()
        .arg("--version")
        .env(TEST_VERSION_ENV, CUR)
        .output()
        .unwrap();
    let out = text(&o.stdout);
    assert!(out.starts_with(&format!("zam-server {CUR} (")), "{out}");
    let o = common::process::command()
        .arg("--version")
        .output()
        .unwrap();
    let out = text(&o.stdout);
    assert!(
        out.starts_with(&format!("zam-server {} (", env!("CARGO_PKG_VERSION"))),
        "{out}"
    );
}
