//! Поддельный API выпусков GitHub (M8.9 §4, §9): `axum` на `127.0.0.1:<свободный порт>` со своим
//! потоком и рантаймом — годится и асинхронным тестам сервера (проверка выпусков, `/admin/update`),
//! и синхронным (процесс `zam-server`, помощник обновления). Останавливается при сбросе.
//!
//! Маршруты (владелец и имя репозитория в пути — любые):
//! - `GET /repos/{owner}/{repo}/releases` — заданные выпуски по порядку
//!   [`FakeGithub::set_releases`] (черновики тоже, как у владельца репозитория; `?per_page` не
//!   читается) с `ETag` — хэшем тела:
//!   `If-None-Match` с ним — `304` без тела (новый набор выпусков — новый `ETag`);
//! - `GET /repos/{owner}/{repo}/releases/tags/{tag}` — выпуск; черновик и неизвестный — `404`;
//! - `GET /dl/{tag}/{name}` — файл выпуска из байтов теста; ссылки `browser_download_url` в JSON
//!   ведут сюда же. **[решение исполнителя M8.9]**: тег в пути — `SHA256SUMS` одно имя у всех
//!   выпусков, общий `/dl/{name}` смешал бы их.
//!
//! Ответ API (кроме `/dl/`) подменяется: [`FakeGithub::rate_limit`] — лимит GitHub (403/429,
//! `x-ratelimit-remaining: 0`, `x-ratelimit-reset`), [`FakeGithub::set_override`] — любой код,
//! заголовки и тело; [`FakeGithub::push_reply`] — разовый ответ следующему запросу API (очередь,
//! раньше подмены); [`FakeGithub::set_delay`] — медленный GitHub: ответ API позже на заданное
//! время. Каждый запрос запоминается: [`FakeGithub::requests`], [`FakeGithub::count`].
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Репозиторий по умолчанию `[update] repo`.
pub const REPO: &str = "ogoun/ZeroAIMemory";

/// Файл выпуска.
#[derive(Debug, Clone)]
pub struct FakeAsset {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Выпуск поддельного API.
#[derive(Debug, Clone)]
pub struct FakeRelease {
    pub tag: String,
    pub draft: bool,
    pub prerelease: bool,
    pub published_at: Option<String>,
    /// Текст выпуска (`body`); `None` — `null`, как у выпуска без описания.
    pub body: Option<String>,
    pub assets: Vec<FakeAsset>,
}

impl FakeRelease {
    /// Опубликованный prerelease (как все выпуски ZeroAIMemory) с текстом «Выпуск <тег>», без
    /// файлов.
    pub fn new(tag: &str) -> FakeRelease {
        FakeRelease {
            tag: tag.to_string(),
            draft: false,
            prerelease: true,
            published_at: Some("2026-12-01T10:00:00Z".into()),
            body: Some(format!("Выпуск {tag}")),
            assets: Vec::new(),
        }
    }

    /// Черновик (`published_at = null`).
    pub fn draft(mut self) -> FakeRelease {
        self.draft = true;
        self.published_at = None;
        self
    }

    /// Не prerelease.
    pub fn stable(mut self) -> FakeRelease {
        self.prerelease = false;
        self
    }

    pub fn body(mut self, body: Option<&str>) -> FakeRelease {
        self.body = body.map(str::to_string);
        self
    }

    pub fn asset(mut self, name: &str, bytes: impl Into<Vec<u8>>) -> FakeRelease {
        self.assets.push(FakeAsset {
            name: name.to_string(),
            bytes: bytes.into(),
        });
        self
    }

    /// Комплект сервера `zam-server-<V>-<платформа>-<сборка>.{zip|tar.gz}` версии тега.
    pub fn bundle(self, platform: &str, flavor: &str, bytes: impl Into<Vec<u8>>) -> FakeRelease {
        let v = zam_core::version::parse(&self.tag).expect("тег выпуска — версия");
        let name = zam_server::update::releases::asset_name(&v, platform, flavor);
        self.asset(&name, bytes)
    }

    /// `SHA256SUMS` по файлам выпуска на момент вызова — формат `sha256sum` (`<hex>  <имя>`).
    pub fn with_sums(self) -> FakeRelease {
        let text: String = self
            .assets
            .iter()
            .map(|a| format!("{}  {}\n", sha256_hex(&a.bytes), a.name))
            .collect();
        self.asset("SHA256SUMS", text)
    }
}

/// SHA-256 байтов, hex в нижнем регистре.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Заданный ответ API вместо выпусков.
#[derive(Debug, Clone)]
pub struct FakeReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Запрос, который получил поддельный API, и код ответа на него.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    /// Путь с query.
    pub path: String,
    /// Заголовки, имена строчными.
    pub headers: HashMap<String, String>,
    /// Код ответа (`304` — `If-None-Match` совпал).
    pub status: u16,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

struct Shared {
    /// `http://127.0.0.1:<порт>` — для ссылок файлов.
    base: String,
    releases: Mutex<Vec<FakeRelease>>,
    api_reply: Mutex<Option<FakeReply>>,
    /// Разовые ответы API по очереди (раньше `api_reply`).
    queue: Mutex<VecDeque<FakeReply>>,
    /// Задержка ответа API (`/dl/` — без неё).
    delay: Mutex<Duration>,
    seen: Mutex<Vec<Seen>>,
}

/// Поддельный API выпусков; останавливается при сбросе.
pub struct FakeGithub {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl FakeGithub {
    /// Поднимает сервер без выпусков.
    pub fn start() -> FakeGithub {
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (shared_tx, shared_rx) = std::sync::mpsc::channel::<Arc<Shared>>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("fake-github".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    addr_tx.send(listener.local_addr().unwrap()).unwrap();
                    let st = shared_rx.recv().unwrap();
                    let app = axum::Router::new().fallback(handle).with_state(st);
                    let _ = axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            let _ = stop_rx.await;
                        })
                        .await;
                });
            })
            .unwrap();
        let addr: SocketAddr = addr_rx.recv().unwrap();
        let shared = Arc::new(Shared {
            base: format!("http://{addr}"),
            releases: Mutex::new(Vec::new()),
            api_reply: Mutex::new(None),
            queue: Mutex::new(VecDeque::new()),
            delay: Mutex::new(Duration::ZERO),
            seen: Mutex::new(Vec::new()),
        });
        shared_tx.send(shared.clone()).unwrap();
        FakeGithub {
            addr,
            shared,
            stop: Some(stop_tx),
        }
    }

    /// `[update] api_url`: `http://127.0.0.1:<порт>`.
    pub fn api_url(&self) -> String {
        self.shared.base.clone()
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Ссылка файла выпуска (`browser_download_url`).
    pub fn asset_url(&self, tag: &str, name: &str) -> String {
        format!("{}/dl/{tag}/{name}", self.shared.base)
    }

    /// Выпуски по порядку ответа (GitHub отдаёт новые первыми).
    pub fn set_releases(&self, releases: Vec<FakeRelease>) {
        *self.shared.releases.lock().unwrap() = releases;
    }

    /// Ответ API вместо выпусков (`None` — снять); `/dl/` не затрагивает.
    pub fn set_override(&self, reply: Option<FakeReply>) {
        *self.shared.api_reply.lock().unwrap() = reply;
    }

    /// Разовый ответ следующему запросу API (очередь; раньше [`FakeGithub::set_override`]);
    /// `/dl/` не затрагивает.
    pub fn push_reply(&self, reply: FakeReply) {
        self.shared.queue.lock().unwrap().push_back(reply);
    }

    /// Медленный GitHub: каждый ответ API — через `delay` (M8.10 §11, D88); `/dl/` — сразу.
    pub fn set_delay(&self, delay: Duration) {
        *self.shared.delay.lock().unwrap() = delay;
    }

    /// Лимит GitHub на запросы API: `status` (403 или 429), `x-ratelimit-remaining: 0`,
    /// `x-ratelimit-reset: <reset>` (секунды Unix) и текст GitHub. Снять — `set_override(None)`.
    pub fn rate_limit(&self, status: u16, reset: i64) {
        self.set_override(Some(FakeReply {
            status,
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("x-ratelimit-limit".into(), "60".into()),
                ("x-ratelimit-remaining".into(), "0".into()),
                ("x-ratelimit-reset".into(), reset.to_string()),
            ],
            body: json!({
                "message": "API rate limit exceeded for 127.0.0.1.",
                "documentation_url": "https://docs.github.com/rest/overview/resources-in-the-rest-api#rate-limiting"
            })
            .to_string()
            .into_bytes(),
        }));
    }

    /// Все полученные запросы по порядку.
    pub fn requests(&self) -> Vec<Seen> {
        self.shared.seen.lock().unwrap().clone()
    }

    /// Число полученных запросов.
    pub fn count(&self) -> usize {
        self.shared.seen.lock().unwrap().len()
    }

    /// Последний запрос (нет — паника).
    pub fn last(&self) -> Seen {
        self.requests().pop().expect("запросов не было")
    }
}

impl Drop for FakeGithub {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

/// JSON выпуска, как у GitHub REST (поля, которые читает сервер, и несколько соседних).
fn release_json(base: &str, owner_repo: &str, id: usize, r: &FakeRelease) -> Value {
    let assets: Vec<Value> = r
        .assets
        .iter()
        .enumerate()
        .map(|(i, a)| {
            json!({
                "id": id * 100 + i,
                "name": a.name,
                "label": null,
                "content_type": "application/octet-stream",
                "state": "uploaded",
                "size": a.bytes.len(),
                "browser_download_url": format!("{base}/dl/{}/{}", r.tag, a.name),
            })
        })
        .collect();
    json!({
        "id": id,
        "url": format!("{base}/repos/{owner_repo}/releases/{id}"),
        "html_url": format!("https://github.com/{owner_repo}/releases/tag/{}", r.tag),
        "tag_name": r.tag,
        "name": r.tag,
        "draft": r.draft,
        "prerelease": r.prerelease,
        "created_at": "2026-12-01T09:00:00Z",
        "published_at": r.published_at,
        "body": r.body,
        "assets": assets,
    })
}

fn reply(status: u16, headers: &[(String, String)], body: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap();
    for (k, v) in headers {
        resp.headers_mut().append(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    resp
}

fn not_found() -> Response {
    reply(
        404,
        &[("content-type".into(), "application/json".into())],
        br#"{"message":"Not Found"}"#.to_vec(),
    )
}

async fn handle(State(st): State<Arc<Shared>>, req: Request) -> Response {
    let path = req.uri().path().to_string();
    let mut seen = Seen {
        method: req.method().to_string(),
        path: req
            .uri()
            .path_and_query()
            .map_or(path.clone(), |p| p.to_string()),
        headers: req
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        status: 0,
    };
    // запрос учтён сразу (код — после ответа): медленный ответ ([`FakeGithub::set_delay`]) уже
    // виден в `count()`
    let at = {
        let mut all = st.seen.lock().unwrap();
        all.push(seen.clone());
        all.len() - 1
    };
    let delay = *st.delay.lock().unwrap();
    if !delay.is_zero() && path.starts_with("/repos/") {
        tokio::time::sleep(delay).await;
    }
    let resp = route(&st, &path, &seen);
    seen.status = resp.status().as_u16();
    st.seen.lock().unwrap()[at] = seen;
    resp
}

fn route(st: &Shared, path: &str, seen: &Seen) -> Response {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["dl", tag, name] => {
            let releases = st.releases.lock().unwrap();
            let file = releases
                .iter()
                .filter(|r| r.tag == *tag)
                .flat_map(|r| r.assets.iter())
                .find(|a| a.name == *name);
            match file {
                Some(a) => reply(
                    200,
                    &[("content-type".into(), "application/octet-stream".into())],
                    a.bytes.clone(),
                ),
                None => not_found(),
            }
        }
        ["repos", owner, repo, "releases", rest @ ..] => {
            if let Some(r) = st.queue.lock().unwrap().pop_front() {
                return reply(r.status, &r.headers, r.body);
            }
            if let Some(r) = st.api_reply.lock().unwrap().clone() {
                return reply(r.status, &r.headers, r.body);
            }
            let owner_repo = format!("{owner}/{repo}");
            let releases = st.releases.lock().unwrap().clone();
            match rest {
                [] => {
                    let list: Vec<Value> = releases
                        .iter()
                        .enumerate()
                        .map(|(i, r)| release_json(&st.base, &owner_repo, i + 1, r))
                        .collect();
                    let body = Value::Array(list).to_string().into_bytes();
                    let etag = format!("\"{}\"", &sha256_hex(&body)[..32]);
                    if seen.header("if-none-match") == Some(etag.as_str()) {
                        return reply(304, &[("etag".into(), etag)], Vec::new());
                    }
                    reply(
                        200,
                        &[
                            ("content-type".into(), "application/json".into()),
                            ("etag".into(), etag),
                        ],
                        body,
                    )
                }
                ["tags", tag] => match releases
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.tag == *tag && !r.draft)
                {
                    Some((i, r)) => reply(
                        200,
                        &[("content-type".into(), "application/json".into())],
                        release_json(&st.base, &owner_repo, i + 1, r)
                            .to_string()
                            .into_bytes(),
                    ),
                    None => not_found(),
                },
                _ => not_found(),
            }
        }
        _ => not_found(),
    }
}
