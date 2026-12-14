//! Рендер Markdown (§12, §15.2): `POST /render` (предпросмотр редактора),
//! `GET /render/highlight.css`, резолвер ссылок сервера и кэш HTML заметок.
//!
//! **Резолвер.** `Resolver` из `zam-markdown` синхронный, а поиск узлов — асинхронный,
//! поэтому цели вики-ссылок разрешаются заранее, до рендера, одним чтением базы — общим с
//! рёбрами графа кодом [`zam_store::links::resolve_link`] (граф и HTML не расходятся):
//! - цель декодируется из percent-encoding;
//! - цель с `/` — путь в том же пространстве (только живые заметки);
//! - иначе имя — первая по `path`;
//! - href — `#/n/<node_id>`, с якорем `#h-<slug(якорь)>`;
//! - не найдено → `None` (битая ссылка, предупреждение рендера).
//!
//! Ссылки на вложения `_attachments/<sha16>/<имя>` тоже разрешаются заранее
//! (`resolve_attachment`): сначала в пространстве заметки, затем в любом доступном
//! зрителю (по токену — кроме Human; участнику общего решения — только пространство
//! решения, §11.6). URL — `api/v1/blobs/<sha256>/<имя в
//! percent-encoding>`; администратору, действующему от имени другого пользователя,
//! добавляется `?user=<id>` (браузер не передаёт `X-Zam-User` в `<img src>`).
//!
//! **Кэш.** Два LRU: обычный — 512 записей с HTML до [`RENDER_CACHE_MAX_HTML`] (256 КиБ),
//! крупный — HTML до [`RENDER_CACHE_LARGE_MAX_HTML`] (8 МиБ) суммарно не больше
//! [`RENDER_CACHE_LARGE_BYTES`] (32 МиБ): тяжёлая, но допустимая заметка (код до бюджета
//! подсветки 4 МиБ HTML) рендерится раз, а не на каждый GET (задача 8 M5, раунд 2). Ключ —
//! `(content_hash, RENDER_VERSION, space_id,
//! user_id, viewer, поколение)`: `user_id` — владелец базы заметки; href вики-ссылок
//! зависят от узлов пространства, URL вложений — ещё и от вида зрителя ([`Viewer`]:
//! токен не видит вложений Human, участник — вложений вне решения, администратору от
//! имени другого нужен `?user=`).
//! Поколение ([`RenderGenerations`]) растёт при создании, переносе, удалении и
//! восстановлении узлов пространства и при загрузке вложения, поэтому появление или
//! исчезновение цели ссылки сразу видно в HTML. Поколение читается до разрешения
//! ссылок: рендер, начатый до изменения, попадает в кэш под старым ключом.
//! Страница отчёта (M5.5) — тот же кэш ([`cached`]) с ключом `entry:<id>:<rev>` вместо хэша и
//! своим резолвером файлов записи ([`super::reports::view`]).
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock, Mutex};

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lru::LruCache;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::Id;
use zam_markdown::{
    HEADER_ID_PREFIX, LinkKind, LinkResolution, RENDER_VERSION, Rendered, Resolver, attachment_ref,
    highlight_css, parse, render_html, render_report_html, slug,
};
use zam_store::links::{percent_decode, resolve_link};
use zam_store::{AttachScope, Db, resolve_attachment};

use super::json_body;
use super::scope::{Mode, Role, node_scope};
use crate::app::AppState;
use crate::auth::Principal;
use crate::error::ApiError;

/// Предел тела `POST /render`, байт (1 МБ).
pub const RENDER_BODY_MAX: usize = 1024 * 1024;
/// Записей в кэше рендера.
pub const RENDER_CACHE_ENTRIES: usize = 512;
/// HTML крупнее идёт в крупный кэш: 512 записей по несколько МБ — слишком много памяти.
pub const RENDER_CACHE_MAX_HTML: usize = 256 * 1024;
/// HTML крупнее не кэшируется вовсе (заметка 5 МБ с бюджетом подсветки 4 МиБ — меньше).
pub const RENDER_CACHE_LARGE_MAX_HTML: usize = 8 * 1024 * 1024;
/// Суммарный HTML крупного кэша, байт: сверх — вытесняются давние записи.
pub const RENDER_CACHE_LARGE_BYTES: usize = 32 * 1024 * 1024;
/// Не больше стольких разных целей вики-ссылок (и отдельно — вложений) разрешается
/// в одной заметке; остальные считаются битыми (защита от тысяч запросов к БД на
/// один рендер).
const WIKI_TARGETS_MAX: usize = 500;

/// Кто смотрит отрендеренный HTML: от этого зависят URL вложений.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Viewer {
    /// Токен: вложения узлов Human не разрешаются.
    Token,
    /// Токен участника общего решения: только вложения пространства решения.
    Member,
    /// Человек (сессия WebUI) в своей базе: администратор или пользователь (§11.4).
    Admin,
    /// Администратор от имени другого пользователя: URL блобов с `?user=<id>`.
    AdminFor(Id),
}

impl Viewer {
    /// Вид зрителя для принципала `p` с ролью `role`, читающего базу пользователя `owner`.
    pub fn of(st: &AppState, p: &Principal, owner: Id, role: Role) -> Viewer {
        match p {
            Principal::Token(_) if matches!(role, Role::Member(_) | Role::Team(_)) => {
                Viewer::Member
            }
            Principal::Token(_) => Viewer::Token,
            Principal::Admin { .. } if owner == st.admin_id => Viewer::Admin,
            Principal::Admin { .. } => Viewer::AdminFor(owner),
            // пользователь видит только свою базу и пространства чужих решений
            Principal::User { .. } if matches!(role, Role::Member(_) | Role::Team(_)) => {
                Viewer::Member
            }
            Principal::User { .. } => Viewer::Admin,
        }
    }
}

/// Контекст разрешения ссылок: пространство заметки и зритель.
#[derive(Debug, Clone, Copy)]
pub struct RenderCtx {
    pub space: Id,
    pub viewer: Viewer,
}

/// `(content_hash, RENDER_VERSION, space_id, user_id, viewer, поколение)`.
pub type RenderKey = (String, u32, Id, Id, Viewer, u64);
/// Кэш HTML заметок: обычные записи и крупные с пределом суммы байт.
pub struct RenderLru {
    small: LruCache<RenderKey, Arc<Rendered>>,
    large: LruCache<RenderKey, Arc<Rendered>>,
    large_bytes: usize,
}

impl RenderLru {
    /// Записей в обоих кэшах.
    pub fn len(&self) -> usize {
        self.small.len() + self.large.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn get(&mut self, key: &RenderKey) -> Option<Arc<Rendered>> {
        self.small
            .get(key)
            .cloned()
            .or_else(|| self.large.get(key).cloned())
    }

    fn put(&mut self, key: RenderKey, r: Arc<Rendered>) {
        let n = r.html.len();
        if n <= RENDER_CACHE_MAX_HTML {
            self.small.put(key, r);
            return;
        }
        if n > RENDER_CACHE_LARGE_MAX_HTML {
            return;
        }
        if let Some(old) = self.large.put(key, r) {
            self.large_bytes -= old.html.len();
        }
        self.large_bytes += n;
        while self.large_bytes > RENDER_CACHE_LARGE_BYTES {
            match self.large.pop_lru() {
                Some((_, v)) => self.large_bytes -= v.html.len(),
                None => break,
            }
        }
    }
}

/// Кэш HTML заметок.
pub type RenderCache = Arc<Mutex<RenderLru>>;

/// Поколения разрешения ссылок для ключа кэша рендера.
///
/// Вики-ссылки разрешаются в пространстве заметки, поэтому создание, перенос,
/// удаление и восстановление узлов увеличивают счётчик `(user, space)`. Вложения
/// разрешаются во всех пространствах пользователя — загрузка увеличивает его общий
/// счётчик. Поколение пространства — сумма двух счётчиков: она растёт при любом
/// изменении, и старые записи кэша больше не находятся (их вытеснит LRU).
#[derive(Debug, Default)]
pub struct RenderGenerations {
    /// `(user, Some(space))` — узлы пространства; `(user, None)` — вложения пользователя.
    counters: Mutex<HashMap<(Id, Option<Id>), u64>>,
}

impl RenderGenerations {
    fn bump(&self, key: (Id, Option<Id>)) {
        let mut m = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        *m.entry(key).or_default() += 1;
    }

    /// Изменился состав узлов пространства `space` пользователя `user`.
    pub fn bump_space(&self, user: Id, space: Id) {
        self.bump((user, Some(space)));
    }

    /// У пользователя `user` появилось вложение.
    pub fn bump_user(&self, user: Id) {
        self.bump((user, None));
    }

    /// Текущее поколение пространства; читать до разрешения ссылок.
    pub fn get(&self, user: Id, space: Id) -> u64 {
        let m = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let n = |k| m.get(&k).copied().unwrap_or(0);
        n((user, Some(space))) + n((user, None))
    }
}

pub fn new_cache() -> RenderCache {
    let n = NonZeroUsize::new(RENDER_CACHE_ENTRIES).expect("ненулевой размер");
    // крупных записей не больше, чем помещается минимальных крупных в сумму байт
    let large = NonZeroUsize::new(RENDER_CACHE_LARGE_BYTES / RENDER_CACHE_MAX_HTML)
        .expect("ненулевой размер");
    Arc::new(Mutex::new(RenderLru {
        small: LruCache::new(n),
        large: LruCache::new(large),
        large_bytes: 0,
    }))
}

/// Ключ кэша для текста с хэшем `content_hash` в пространстве `space` пользователя
/// `user` для зрителя `viewer` при текущем поколении ссылок пространства.
pub fn cache_key(
    st: &AppState,
    content_hash: &str,
    space: Id,
    user: Id,
    viewer: Viewer,
) -> RenderKey {
    (
        content_hash.to_string(),
        RENDER_VERSION,
        space,
        user,
        viewer,
        st.render_gen.get(user, space),
    )
}

/// Запись из кэша (отравленный мьютекс не мешает: кэш — только ускорение).
pub fn cache_get(st: &AppState, key: &RenderKey) -> Option<Arc<Rendered>> {
    let mut c = st.render_cache.lock().unwrap_or_else(|e| e.into_inner());
    c.get(key)
}

fn cache_put(st: &AppState, key: RenderKey, r: Arc<Rendered>) {
    let mut c = st.render_cache.lock().unwrap_or_else(|e| e.into_inner());
    c.put(key, r);
}

/// Рендер с кэшем по ключу `key`.
pub async fn render_cached(
    st: &AppState,
    key: RenderKey,
    db: &Db,
    ctx: RenderCtx,
    text: String,
) -> Result<Arc<Rendered>, ApiError> {
    cached(st, key, render(db, Some(ctx), text)).await
}

/// Кэш рендера по ключу `key`: `make` выполняется только при промахе (отчёт M5.5 — со своим
/// резолвером файлов записи).
pub async fn cached(
    st: &AppState,
    key: RenderKey,
    make: impl Future<Output = Result<Rendered, ApiError>>,
) -> Result<Arc<Rendered>, ApiError> {
    if let Some(r) = cache_get(st, &key) {
        return Ok(r);
    }
    let r = Arc::new(make.await?);
    cache_put(st, key, Arc::clone(&r));
    Ok(r)
}

/// Рендер текста: ссылки разрешаются в контексте `ctx` (`None` — не разрешаются).
/// Сам рендер (CPU) — в `spawn_blocking`.
pub async fn render(db: &Db, ctx: Option<RenderCtx>, text: String) -> Result<Rendered, ApiError> {
    let (links, attachments) = match ctx {
        Some(c) => (
            resolve_wiki(db, c.space, &text).await?,
            resolve_attachments(db, c, &text).await?,
        ),
        None => (HashMap::new(), HashMap::new()),
    };
    render_with(text, MapResolver { links, attachments }).await
}

/// Рендер с готовым резолвером; CPU — в `spawn_blocking`.
pub async fn render_with(
    text: String,
    resolver: impl Resolver + Send + 'static,
) -> Result<Rendered, ApiError> {
    tokio::task::spawn_blocking(move || render_html(&text, &resolver))
        .await
        .map_err(|e| ApiError::aborted("рендер", &e))
}

/// Рендер тела отчёта с готовым резолвером ([`render_report_html`]: схемы ссылок отчёта);
/// CPU — в `spawn_blocking`.
pub async fn render_report_with(
    text: String,
    resolver: impl Resolver + Send + 'static,
) -> Result<Rendered, ApiError> {
    tokio::task::spawn_blocking(move || render_report_html(&text, &resolver))
        .await
        .map_err(|e| ApiError::aborted("рендер", &e))
}

/// Ссылки на вложения документа → URL блобов (неразрешённые отсутствуют).
/// Ключ — `(sha16 в нижнем регистре, декодированное имя)`, как их передаёт рендер.
async fn resolve_attachments(
    db: &Db,
    ctx: RenderCtx,
    text: &str,
) -> Result<HashMap<(String, String), String>, ApiError> {
    let mut refs: Vec<(String, String)> = parse(text)
        .links
        .into_iter()
        .filter(|l| l.kind != LinkKind::Wiki)
        .filter_map(|l| match attachment_ref(&l.target) {
            Some((sha16, Some(name))) => Some((sha16, name)),
            _ => None,
        })
        .collect();
    refs.sort();
    refs.dedup();
    refs.truncate(WIKI_TARGETS_MAX);
    let scope = attach_scope(ctx);
    let mut out = HashMap::new();
    for (sha16, name) in refs {
        if let Some((sha, _mime)) = resolve_attachment(db, &sha16, &name, scope).await? {
            let mut url = format!("api/v1/blobs/{sha}/{}", percent_encode(&name));
            if let Viewer::AdminFor(u) = ctx.viewer {
                url.push_str(&format!("?user={u}"));
            }
            out.insert((sha16, name), url);
        }
    }
    Ok(out)
}

/// Где искать вложения ссылок документа зрителя `ctx`: сначала пространство заметки; токен не
/// видит вложений Human, участник решения — вложений вне пространства решения (§11.6). Общее у
/// HTML-рендера и PDF заметки (M8.6).
pub(crate) fn attach_scope(ctx: RenderCtx) -> AttachScope {
    AttachScope {
        prefer_space: Some(ctx.space),
        allow_human: !matches!(ctx.viewer, Viewer::Token | Viewer::Member),
        only_space: ctx.viewer == Viewer::Member,
    }
}

/// Percent-encoding сегмента пути: всё, кроме `A–Z a–z 0–9 - . _ ~`, — `%XX` байтов UTF-8.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Цели вики-ссылок документа → id заметок (неразрешённые отсутствуют): одно чтение базы,
/// разрешение — [`resolve_link`] (общее с рёбрами графа).
pub async fn resolve_wiki(db: &Db, space: Id, text: &str) -> Result<HashMap<String, Id>, ApiError> {
    let mut links: Vec<zam_markdown::Link> = parse(text)
        .links
        .into_iter()
        .filter(|l| l.kind == LinkKind::Wiki)
        .collect();
    links.sort_by(|a, b| a.target.cmp(&b.target));
    links.dedup_by(|a, b| a.target == b.target);
    links.truncate(WIKI_TARGETS_MAX);
    Ok(db
        .read(move |c| {
            let mut out = HashMap::new();
            for l in links {
                // путь источника вики-ссылке не нужен: цель — имя или путь от корня
                if let Some(id) = resolve_link(c, space, "", &l)? {
                    out.insert(l.target, id);
                }
            }
            Ok(out)
        })
        .await?)
}

/// Резолвер по заранее разрешённым целям.
struct MapResolver {
    links: HashMap<String, Id>,
    /// `(sha16, имя)` → URL блоба.
    attachments: HashMap<(String, String), String>,
}

/// Вики-ссылка по заранее разрешённым целям `links` ([`resolve_wiki`]): href `#/n/<id>` с
/// якорем `#h-<slug>`.
pub fn wiki_link(
    links: &HashMap<String, Id>,
    target: &str,
    anchor: Option<&str>,
) -> Option<LinkResolution> {
    let id = links.get(target)?;
    let mut href = format!("#/n/{id}");
    if let Some(a) = anchor {
        href.push('#');
        href.push_str(HEADER_ID_PREFIX);
        href.push_str(&slug(&percent_decode(a)));
    }
    Some(LinkResolution { href, exists: true })
}

impl Resolver for MapResolver {
    fn wiki(&self, target: &str, anchor: Option<&str>) -> Option<LinkResolution> {
        wiki_link(&self.links, target, anchor)
    }

    fn attachment(&self, sha16: &str, filename: &str) -> Option<String> {
        self.attachments
            .get(&(sha16.to_ascii_lowercase(), filename.to_string()))
            .cloned()
    }
}

#[derive(Deserialize)]
pub struct Preview {
    md: String,
    /// Узел, в пространстве которого разрешаются вики-ссылки.
    base_node: Option<String>,
}

/// `POST /render {md, base_node?}` → `{html, toc, links, warnings}`; тело ≤ 1 МБ.
pub async fn preview(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let req: Preview = json_body(body)?;
    let (db, ctx) = match &req.base_node {
        Some(id) => {
            let sc = node_scope(&st, &p, &headers, id, Mode::Read).await?;
            let ctx = RenderCtx {
                space: sc.space.id,
                viewer: Viewer::of(&st, &p, sc.owner, sc.role),
            };
            (Some(sc.db), Some(ctx))
        }
        None => (None, None),
    };
    let r = match db {
        Some(db) => render(&db, ctx, req.md).await?,
        None => {
            let md = req.md;
            tokio::task::spawn_blocking(move || render_html(&md, &zam_markdown::NoResolve))
                .await
                .map_err(|e| ApiError::aborted("рендер", &e))?
        }
    };
    Ok(Json(json!({
        "html": r.html,
        "toc": r.toc,
        "links": r.links,
        "warnings": r.warnings,
    })))
}

/// Сильный `ETag` стилей подсветки — `"<blake3 hex>"` содержимого: CSS вычисляется один раз
/// на процесс, тег — тоже.
static HIGHLIGHT_ETAG: LazyLock<HeaderValue> = LazyLock::new(|| {
    let hex = blake3::hash(highlight_css().as_bytes()).to_hex();
    HeaderValue::from_str(&format!("\"{hex}\"")).expect("hex — допустимый заголовок")
});

/// `GET /render/highlight.css` — стили подсветки кода. Кэш — проверкой (M7.2, §5.1 п. 10):
/// `ETag` по хэшу содержимого, `Cache-Control: private, no-cache`, на совпавший
/// `If-None-Match` — 304. Новый вывод `highlight_css` браузер получает сразу, без ручной
/// версии в адресе; параметр `?v=` WebUI принимается и не влияет.
pub async fn highlight(_: Principal, headers: HeaderMap) -> Response {
    let etag = &*HIGHLIGHT_ETAG;
    let tag = etag.to_str().expect("ASCII").trim_matches('"');
    let mut r = if super::files::not_modified(&headers, tag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut r = highlight_css().into_response();
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/css; charset=utf-8"),
        );
        r
    };
    let h = r.headers_mut();
    h.insert(header::ETAG, etag.clone());
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_html_cached_within_byte_budget() {
        let mk = |n: usize| {
            Arc::new(Rendered {
                html: "x".repeat(n),
                toc: Vec::new(),
                links: Vec::new(),
                warnings: Vec::new(),
            })
        };
        let key = |i: u64| {
            (
                "h".to_string(),
                RENDER_VERSION,
                Id::new(),
                Id::new(),
                Viewer::Admin,
                i,
            )
        };
        let c = new_cache();
        let mut c = c.lock().unwrap();
        let k0 = key(0);
        c.put(k0.clone(), mk(RENDER_CACHE_MAX_HTML));
        assert!(c.small.contains(&k0));
        // слишком крупный — не кэшируется
        let k1 = key(1);
        c.put(k1.clone(), mk(RENDER_CACHE_LARGE_MAX_HTML + 1));
        assert!(c.get(&k1).is_none());
        // крупные: сумма не больше предела, давние вытесняются
        let keys: Vec<RenderKey> = (2..8).map(key).collect();
        for k in &keys {
            c.put(k.clone(), mk(6 * 1024 * 1024));
        }
        assert!(c.large_bytes <= RENDER_CACHE_LARGE_BYTES);
        assert!(c.get(&keys[5]).is_some());
        assert!(c.get(&keys[0]).is_none());
        assert_eq!(
            c.large_bytes,
            c.large.iter().map(|(_, v)| v.html.len()).sum::<usize>()
        );
    }

    #[test]
    fn generations_per_space_and_user() {
        let g = RenderGenerations::default();
        let (u, s1, s2) = (Id::new(), Id::new(), Id::new());
        assert_eq!((g.get(u, s1), g.get(u, s2)), (0, 0));
        g.bump_space(u, s1);
        assert_eq!((g.get(u, s1), g.get(u, s2)), (1, 0));
        // вложение — во всех пространствах пользователя
        g.bump_user(u);
        assert_eq!((g.get(u, s1), g.get(u, s2)), (2, 1));
        // другой пользователь не затронут
        assert_eq!(g.get(Id::new(), s1), 0);
    }

    #[test]
    fn resolver_href() {
        let id = Id::new();
        let sha = "0123456789abcdef".to_string();
        let r = MapResolver {
            links: HashMap::from([("Цель".to_string(), id)]),
            attachments: HashMap::from([(
                (sha.clone(), "a.png".to_string()),
                "api/v1/blobs/x/a.png".to_string(),
            )]),
        };
        assert_eq!(
            r.wiki("Цель", Some("Мой Раздел")).unwrap().href,
            format!("#/n/{id}#h-мой-раздел")
        );
        assert_eq!(r.wiki("Цель", None).unwrap().href, format!("#/n/{id}"));
        assert!(r.wiki("Нет", None).is_none());
        assert_eq!(
            r.attachment("0123456789ABCDEF", "a.png").as_deref(),
            Some("api/v1/blobs/x/a.png")
        );
        assert!(r.attachment(&sha, "b.png").is_none());
        assert_eq!(percent_encode("кот 1.png"), "%D0%BA%D0%BE%D1%82%201.png");
    }
}
