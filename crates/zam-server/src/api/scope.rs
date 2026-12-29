//! Адресация пространств и политика доступа (§7.1, §11.4, §11.6).
//!
//! `SpaceRef` в пути `{space}` или поле `space`: `rules` | `human` | `knowledge` |
//! GUID решения (UUID с дефисами, регистр не важен) | `Id` пространства (26 символов).
//! Неизвестное → 404.
//!
//! **Области.** Запрос работает в одной базе: личной базе пользователя запроса или базе
//! владельца общего решения — и тогда только в пространстве этого решения ([`MemScope`]):
//! - GUID решения ищется в реестре `system.db` (каждый запрос, без кэша): роль → база
//!   владельца → пространство `space_id`. Не зарегистрирован → 404;
//! - `Id` пространства — в личной базе, иначе только `space_id` решения из реестра;
//! - узел по id ([`node_scope`]) — в личной базе, затем в базах владельцев решений, где у
//!   пользователя есть запрос доступа; узел принимается, только если он в пространстве
//!   решения (иначе 404: Rules, Human, Knowledge владельца участнику не видны);
//! - запись журнала по id ([`entry_scope`]) — то же правило, что у узла;
//! - ребро графа по id ([`edge_scope`]) — по пространству источника; видимость цели и
//!   область графа ([`graph_spaces`]) — участнику только пространство решения.
//!
//! **Политика:**
//! - `Human` по токену → 404 (существование не раскрывается) — для чтения и записи; сессии
//!   WebUI (администратор, пользователь — свой, §11.4) Human доступен;
//! - сессия пользователя — как его `rw`-токен, но Rules пишет без `rules.agent_write` (это
//!   настройка записи агентов) **[решение исполнителя, задача 12 M4]**;
//! - запись по токену `ro` → 403;
//! - запись в `Rules` по токену при `rules.agent_write = false` → 403;
//! - **правила проекта** (M9.1, правила проекта §5): запись в каталог `rules/` пространства
//!   решения по токену при `rules.agent_write = false` → 403 [`PROJECT_RULES_WRITE_DENIED`]
//!   (участнику — [`PROJECT_RULES_WRITE_DENIED_MEMBER`]); помощник [`guard_project_rules`]. Узел
//!   по id проверяется в [`node_scope`] при [`Mode::Write`] (путь найденного узла), ребро — в
//!   [`edge_scope`] (путь узла-источника), пути из запроса — в обработчиках;
//! - участник: доступ только при одобренном запросе (`pending`/`rejected`/`revoked` → 403
//!   `/problems/solution-access`), запись — при режиме участника `rw` и токене `rw`;
//! - администратор может всё;
//! - **область токена** (M8.2 §1.2): токен с ограниченной областью ([`zam_store::TokenScope`]:
//!   список решений и признак Knowledge; `tokens.scope = NULL` — «всё», как раньше) к
//!   пространству решения вне списка — 403 `/problems/token-scope` с именем проекта и советом
//!   ([`token_scope_solution_denied`]), к Knowledge без признака — 403
//!   [`TOKEN_SCOPE_KNOWLEDGE`]; не 404: проекты свои, скрывать их от владельца токена незачем.
//!   Rules — любому токену (запись — как раньше, по `rules.agent_write`), Human — 404, как
//!   раньше. Отказ — в [`check_access`], поэтому его дают все маршруты по адресу (пространство,
//!   узел, запись, ребро, выжимка, Vault), а сводные списки, отбирающие пространства
//!   [`token_can_read`] (поиск, `/recall`, граф, `GET /spaces`, …), молча их исключают; списки,
//!   читающие базу целиком, отбирают строки [`ScopeFilter`]. Веб-сессии не ограничиваются;
//! - отчёт (M5.5 §4, §7): токену не существует — 404 на любом маршруте записи по id раньше
//!   прав и режима ([`hidden_entry`] в [`entry_scope`]); сессии WebUI изменяющий маршрут — 409
//!   `/problems/report-immutable` ([`deny_report_mutation`]); удаление и восстановление — только
//!   владелец решения в своей сессии WebUI, остальным сессиям (участникам, администратору от
//!   имени другого) 403 ([`report_trash_allowed`]).
//!
//! Настройка `rules.agent_write` и роль в решении читаются из `system.db` на каждом запросе
//! (решения о доступе не кэшируются): отзыв действует со следующего запроса.
use std::collections::HashSet;

use axum::http::HeaderMap;
use zam_core::space::is_project_rules_path;
use zam_core::{Id, SolutionGuid, TargetKind};
use zam_store::{
    Access, Db, EdgeView, Entry, EntryKind, Node, SolutionInfo, SolutionRole, Space, SpaceKind,
    StoreError, TeamRole, TokenScope, User, get_edge, get_entry, get_node, get_solution, get_space,
    list_spaces, space_of_kind,
};

use crate::app::AppState;
use crate::auth::{Principal, target_user};
use crate::error::ApiError;

/// Ключ настройки записи агента в Rules.
pub const RULES_AGENT_WRITE: &str = "rules.agent_write";

/// Чтение или запись.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Write,
}

/// Отношение запроса к области памяти.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Личное пространство пользователя (Rules, Human, Knowledge).
    Personal,
    /// Своё решение.
    Owner,
    /// Одобренный участник чужого решения с режимом.
    Member(Access),
    /// Участник общей памяти команды с его ролью.
    Team(TeamRole),
    /// Администратор (cookie WebUI) — без ограничений.
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Personal => "personal",
            Role::Owner => "owner",
            Role::Member(_) => "member",
            Role::Team(_) => "team",
            Role::Admin => "admin",
        }
    }

    /// Режим доступа к области: участнику — его режим, администратору — `admin`,
    /// остальным — `rw`.
    pub fn access_str(self) -> &'static str {
        match self {
            Role::Member(a) => a.as_str(),
            Role::Team(role) if role.can_moderate() => "rw",
            Role::Team(_) => "ro",
            Role::Admin => "admin",
            Role::Personal | Role::Owner => "rw",
        }
    }
}

/// Разобранная ссылка на пространство.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceRef {
    Fixed(SpaceKind),
    Solution(SolutionGuid),
    Team,
    Id(Id),
}

impl SpaceRef {
    /// Неизвестная форма → 404 (как и несуществующее пространство).
    pub fn parse(raw: &str) -> Result<SpaceRef, ApiError> {
        let s = raw.trim();
        Ok(match s {
            "rules" => SpaceRef::Fixed(SpaceKind::Rules),
            "human" => SpaceRef::Fixed(SpaceKind::Human),
            "knowledge" => SpaceRef::Fixed(SpaceKind::Knowledge),
            "team" => SpaceRef::Team,
            _ => match s.parse::<SolutionGuid>() {
                Ok(g) => SpaceRef::Solution(g),
                // `Id::from_str` принимает и формы UUID — здесь только 26 символов
                Err(_) if s.len() == 26 => SpaceRef::Id(s.parse().map_err(|_| ApiError::NotFound)?),
                Err(_) => return Err(ApiError::NotFound),
            },
        })
    }
}

/// Пространство по ссылке в **личной** базе пользователя (без реестра решений).
pub async fn find_space(db: &Db, r: &SpaceRef) -> Result<Space, ApiError> {
    match r {
        SpaceRef::Fixed(kind) => Ok(space_of_kind(db, *kind).await?),
        SpaceRef::Solution(g) => get_solution(db, g.as_str())
            .await?
            .ok_or(ApiError::NotFound),
        SpaceRef::Team => Err(ApiError::NotFound),
        SpaceRef::Id(id) => get_space(db, *id).await?.ok_or(ApiError::NotFound),
    }
}

/// `detail` ответа 403 на запись агента в Rules без `rules.agent_write` (M7.3 §6.7 п. 2).
pub const RULES_WRITE_DENIED: &str = "запись в Rules агенту закрыта (rules.agent_write = \
     false): предложите правило: memory_write {path: \"rules:/<путь>\", content, candidate: \
     {reason}} (REST — POST /proposals, CLI — zam rules candidate); решает человек";

/// `detail` 403 записи агента в правила проекта своего решения (M9.1, правила проекта §5).
pub const PROJECT_RULES_WRITE_DENIED: &str = "запись в правила проекта (rules/ решения) агенту \
     закрыта (rules.agent_write = false): предложите правило проекта: memory_write {path: \
     \"solution:/rules/<путь>\", content, candidate: {reason, scope: \"project\"}} (REST — POST \
     /proposals {scope: \"project\"}, CLI — zam rules candidate --project); решает человек";
/// То же в чужом решении (участник): кандидата туда нет (§8.2).
pub const PROJECT_RULES_WRITE_DENIED_MEMBER: &str = "запись в правила проекта (rules/ решения) \
     агенту закрыта (rules.agent_write = false): правило проекта чужого решения пишет \
     человек в WebUI";

/// `detail` 403 `/problems/token-scope` у Knowledge вне области токена (M8.2 §1.2).
pub const TOKEN_SCOPE_KNOWLEDGE: &str = "токен без глобальной области: нужен токен с глобальной \
     областью Knowledge (WebUI, «Аккаунт» → «Мои токены»)";

/// `detail` 403 `/problems/token-scope` у `POST /solutions` ограниченным токеном (M8.2 §1.2):
/// регистрация нового решения или запрос доступа к чужому.
pub const TOKEN_SCOPE_NEW_SOLUTION: &str =
    "ограниченный токен не подключает новые проекты: нужен токен на все проекты";

/// Ограниченная область токена запроса (M8.2 §1.1); токен «всё» и сессии WebUI — `None`.
pub fn token_scope(p: &Principal) -> Option<&TokenScope> {
    match p {
        Principal::Token(t) => t.scope.as_deref(),
        Principal::Admin { .. } | Principal::User { .. } => None,
    }
}

/// 403 `/problems/token-scope` проекта вне области токена: имя проекта (`name`, если известно)
/// или GUID и совет, где выпустить нужный токен (M8.2 §1.2).
pub fn token_scope_solution_denied(name: Option<&str>, guid: &str) -> ApiError {
    let who = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("«{n}»"),
        None => guid.to_string(),
    };
    ApiError::TokenScope {
        detail: format!(
            "токен не даёт доступа к проекту {who}: нужен токен с этим проектом (WebUI, \
             «Аккаунт» → «Мои токены»)"
        ),
        guid: guid.parse().ok(),
    }
}

/// Отказ области `sc` в пространстве `space`: решение вне списка, Knowledge без признака. Rules и
/// Human область не решает (Rules — любому токену, Human — 404 раньше).
fn scope_denial(sc: &TokenScope, space: &Space) -> Option<ApiError> {
    match space.kind {
        SpaceKind::Solution => {
            let guid = space.solution_guid.as_deref().unwrap_or_default();
            (!sc.allows_solution(guid))
                .then(|| token_scope_solution_denied(Some(&space.name), guid))
        }
        SpaceKind::Knowledge => (!sc.knowledge).then(|| ApiError::TokenScope {
            detail: TOKEN_SCOPE_KNOWLEDGE.into(),
            guid: None,
        }),
        SpaceKind::Rules | SpaceKind::Human => None,
    }
}

/// Решение `guid` — в области токена запроса (токен «всё» и сессии WebUI — всегда).
pub fn scope_allows_solution(p: &Principal, guid: &str) -> bool {
    token_scope(p).is_none_or(|s| s.allows_solution(guid))
}

/// Глобальная область Knowledge — в области токена запроса (токен «всё» и сессии — всегда).
pub fn scope_allows_knowledge(p: &Principal) -> bool {
    token_scope(p).is_none_or(|s| s.knowledge)
}

/// Общая память команды — в области токена запроса (токен «всё» и сессии — всегда).
pub fn scope_allows_team(p: &Principal) -> bool {
    token_scope(p).is_none_or(|s| s.team)
}

fn require_team_scope(p: &Principal) -> Result<(), ApiError> {
    if scope_allows_team(p) {
        return Ok(());
    }
    Err(ApiError::TokenScope {
        detail: "токен без доступа к памяти команды: включите «Знания команды» при выпуске токена \
                 (WebUI, «Аккаунт» → «Мои токены»)"
            .into(),
        guid: None,
    })
}

/// 403 `/problems/token-scope`, если решение `guid` вне области токена запроса (маршруты, где
/// решение названо явно до пространства: `/recall`, сессии); имя проекта — из реестра.
pub async fn require_solution_in_scope(
    st: &AppState,
    p: &Principal,
    guid: &str,
) -> Result<(), ApiError> {
    if scope_allows_solution(p, guid) {
        return Ok(());
    }
    let name = match guid.parse::<SolutionGuid>() {
        Ok(g) => st.system.get_solution(&g).await?.map(|i| i.name),
        Err(_) => None,
    };
    Err(token_scope_solution_denied(name.as_deref(), guid))
}

/// Пространства одной базы, видимые ограниченному токену (M8.2 §1.2), — фильтр сводных
/// списков, которые читают базу целиком, а не по пространствам (корзина, кэш, пробы и прогоны
/// проверки, работы, предложения, вложения, сбои индекса). `None` внутри — фильтра нет: сессии
/// WebUI и токен «всё» видят то же, что до M8.2.
pub struct ScopeFilter(Option<HashSet<Id>>);

impl ScopeFilter {
    /// Фильтр принципала `p` для базы `db`: у ограниченного токена — пространства, которые он
    /// читает ([`token_can_read`]: без Human, решения и Knowledge — по области).
    pub async fn of(p: &Principal, db: &Db) -> Result<ScopeFilter, ApiError> {
        if token_scope(p).is_none() && !zam_store::user_db::has_archived_spaces(db).await? {
            return Ok(ScopeFilter(None));
        }
        Ok(ScopeFilter(Some(
            list_spaces(db)
                .await?
                .into_iter()
                .filter(|s| token_can_read(p, s))
                .map(|s| s.id)
                .collect(),
        )))
    }

    /// Ограниченный токен (фильтр действует).
    pub fn is_limited(&self) -> bool {
        self.0.is_some()
    }

    /// Пространство `space` видно.
    pub fn allows(&self, space: Id) -> bool {
        self.0.as_ref().is_none_or(|s| s.contains(&space))
    }

    /// Пространство `space` (необязательное: `None` — объект без пространства) видно; объект
    /// без пространства фильтр не скрывает.
    pub fn allows_opt(&self, space: Option<Id>) -> bool {
        space.is_none_or(|s| self.allows(s))
    }

    /// Видимые пространства по возрастанию id; без фильтра — `None`.
    pub fn ids(&self) -> Option<Vec<Id>> {
        self.0.as_ref().map(|s| {
            let mut v: Vec<Id> = s.iter().copied().collect();
            v.sort_unstable();
            v
        })
    }
}

/// Чистая политика доступа к пространству (см. модуль); роль участника — в
/// [`effective_write`].
pub fn check_access(
    p: &Principal,
    space: &Space,
    mode: Mode,
    rules_agent_write: bool,
) -> Result<(), ApiError> {
    let Principal::Token(t) = p else {
        return Ok(());
    };
    if space.kind == SpaceKind::Human {
        return Err(ApiError::NotFound);
    }
    // область токена (M8.2 §1.2) — раньше режима: ответ называет, какой токен нужен
    if let Some(e) = t.scope.as_deref().and_then(|sc| scope_denial(sc, space)) {
        return Err(e);
    }
    if mode == Mode::Write {
        if t.access == Access::Ro {
            return Err(ApiError::Forbidden);
        }
        if space.kind == SpaceKind::Rules && !rules_agent_write {
            // запись в Rules агенту закрыта — подсказка спонтанного кандидата (M7.3 §6.7 п. 2,
            // решение координатора 52)
            return Err(ApiError::Denied(RULES_WRITE_DENIED.into()));
        }
    }
    Ok(())
}

/// Действующее право записи (§11.6): токен `rw` (сессия пользователя — как `rw`-токен) и
/// роль `Personal | Owner | Member(Rw)`; администратор — всегда.
pub fn effective_write(p: &Principal, role: Role) -> Result<(), ApiError> {
    if let Role::Team(team_role) = role {
        return match p {
            Principal::Token(_) => Err(ApiError::TeamWrite),
            Principal::Admin { .. } | Principal::User { .. } if team_role.can_moderate() => Ok(()),
            Principal::Admin { .. } | Principal::User { .. } => Err(ApiError::TeamWrite),
        };
    }
    match p {
        Principal::Admin { .. } => return Ok(()),
        Principal::Token(t) if t.access == Access::Ro => return Err(ApiError::Forbidden),
        Principal::Token(_) | Principal::User { .. } => {}
    }
    match role {
        Role::Member(Access::Ro) => Err(ApiError::Denied(
            "запись запрещена: доступ участника к решению — ro".into(),
        )),
        _ => Ok(()),
    }
}

/// Токен может читать пространство (для фильтрации списков).
pub fn token_can_read(p: &Principal, space: &Space) -> bool {
    check_access(p, space, Mode::Read, false).is_ok()
}

/// Запись `ro`-токеном запрещена независимо от пространства (решения и т. п.).
pub fn require_rw(p: &Principal) -> Result<(), ApiError> {
    match p {
        Principal::Token(t) if t.access == Access::Ro => Err(ApiError::Forbidden),
        _ => Ok(()),
    }
}

/// Проверка доступа; настройка читается, только если она что-то решает.
pub async fn authorize(
    st: &AppState,
    p: &Principal,
    space: &Space,
    mode: Mode,
) -> Result<(), ApiError> {
    let needs_setting =
        matches!(p, Principal::Token(_)) && mode == Mode::Write && space.kind == SpaceKind::Rules;
    let allowed = needs_setting && rules_agent_write(&st.system).await?;
    check_access(p, space, mode, allowed)
}

/// Серверная настройка [`RULES_AGENT_WRITE`] (нет — `false`): читается на каждом запросе,
/// который она решает (Rules и правила проекта).
async fn rules_agent_write(system: &zam_store::SystemStore) -> Result<bool, ApiError> {
    Ok(system
        .get_setting::<bool>(RULES_AGENT_WRITE)
        .await?
        .unwrap_or(false))
}

/// Запись принципала `p` в пространство `space` подпадает под запрет правил проекта (M9.1,
/// правила проекта §5.1): пространство — решение, принципал — токен (человеческий токен — тоже
/// токен, как у Rules). Сессии WebUI (владелец, участник, администратор) пишут всегда.
fn project_rules_applies(p: &Principal, space: &Space) -> bool {
    space.kind == SpaceKind::Solution && matches!(p, Principal::Token(_))
}

/// Запись в узел `path` решается настройкой `rules.agent_write` (§5.2 п. 1): запрет применим
/// ([`project_rules_applies`]) и путь — правило проекта ([`is_project_rules_path`]).
fn project_rules_guarded(p: &Principal, space: &Space, path: &str) -> bool {
    is_project_rules_path(path) && project_rules_applies(p, space)
}

/// Чистая политика записи в правила проекта (§5.1; `agent_write` — настройка
/// `rules.agent_write`): токен без флага в каталоге `rules/` решения — 403
/// [`PROJECT_RULES_WRITE_DENIED`], участнику чужого решения (`role` — `Member`) —
/// [`PROJECT_RULES_WRITE_DENIED_MEMBER`]; иначе `Ok`. Отказы `ro`, участника `ro` и области
/// токена — раньше, своими проверками (`authorize_role`): здесь они не повторяются.
pub fn check_project_rules(
    p: &Principal,
    space: &Space,
    role: Role,
    path: &str,
    agent_write: bool,
) -> Result<(), ApiError> {
    if !project_rules_guarded(p, space, path) || agent_write {
        return Ok(());
    }
    let detail = match role {
        Role::Member(_) => PROJECT_RULES_WRITE_DENIED_MEMBER,
        Role::Personal | Role::Owner | Role::Team(_) | Role::Admin => PROJECT_RULES_WRITE_DENIED,
    };
    Err(ApiError::Denied(detail.into()))
}

/// Запись в узел `path` пространства `space` (M9.1, правила проекта §5.2): правило проекта
/// (§4.1) по токену без `rules.agent_write` — 403 (`role` — свой текст участнику); иначе `Ok`.
/// Порядок — от дешёвого к дорогому: вид пространства, путь и принципал, затем настройка (она
/// читается, только если что-то решает). Зовут все точки записи узлов (§5.3).
pub async fn guard_project_rules(
    st: &AppState,
    p: &Principal,
    space: &Space,
    role: Role,
    path: &str,
) -> Result<(), ApiError> {
    guard_project_rules_with(&st.system, p, space, role, path).await
}

async fn guard_project_rules_with(
    system: &zam_store::SystemStore,
    p: &Principal,
    space: &Space,
    role: Role,
    path: &str,
) -> Result<(), ApiError> {
    if !project_rules_guarded(p, space, path) {
        return Ok(());
    }
    check_project_rules(p, space, role, path, rules_agent_write(system).await?)
}

/// Запись в правила проекта пространства `space` принципалу `p` закрыта (§5.4: импорт архива
/// проверяет пути плана сам): решение, токен и `rules.agent_write = false`. Настройка читается,
/// только если запрет применим.
pub async fn project_rules_closed(
    st: &AppState,
    p: &Principal,
    space: &Space,
) -> Result<bool, ApiError> {
    Ok(project_rules_applies(p, space) && !rules_agent_write(&st.system).await?)
}

/// Политика пространства и роли для режима `mode`.
async fn authorize_role(
    st: &AppState,
    p: &Principal,
    space: &Space,
    role: Role,
    mode: Mode,
) -> Result<(), ApiError> {
    if matches!(role, Role::Team(_)) {
        require_team_scope(p)?;
    } else {
        authorize(st, p, space, mode).await?;
    }
    if mode == Mode::Write {
        effective_write(p, role)?;
    }
    Ok(())
}

/// Доступная пользователю запроса область одной базы: его личная база (личные
/// пространства и свои решения) или база владельца общего решения (ровно одно пространство
/// решения).
pub struct MemScope {
    /// Кто действует (пользователь токена или `X-Zam-User` администратора).
    pub user: User,
    /// Чья база.
    pub owner: Id,
    pub db: Db,
    pub space: Space,
    pub role: Role,
}

/// То же плюс узел (в том числе удалённый — решает обработчик).
pub struct NodeScope {
    pub user: User,
    pub owner: Id,
    pub db: Db,
    pub space: Space,
    pub node: Node,
    pub role: Role,
}

/// То же плюс запись журнала (в том числе удалённая — решает обработчик).
pub struct EntryScope {
    pub user: User,
    pub owner: Id,
    pub db: Db,
    pub space: Space,
    pub entry: Entry,
    pub role: Role,
}

/// То же плюс ребро графа (живое; `space` — пространство источника).
pub struct EdgeScope {
    pub user: User,
    pub owner: Id,
    pub db: Db,
    pub space: Space,
    pub edge: EdgeView,
    pub role: Role,
}

/// Читаемая область одной базы: личная (все пространства, доступные принципалу) или
/// пространство чужого решения. `role` — отношение пользователя к области (`Personal` для
/// личной базы, `Member` для чужого решения), а не права принципала.
pub struct Readable {
    pub owner: Id,
    pub db: Db,
    pub spaces: Vec<Space>,
    pub role: Role,
}

/// База пользователя запроса.
pub async fn user_db(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<(User, Db), ApiError> {
    let user = target_user(st, p, headers).await?;
    let db = st.users.get(user.id).await?;
    Ok((user, db))
}

fn is_admin(p: &Principal) -> bool {
    p.is_admin()
}

/// Роль в пространстве личной базы.
fn personal_role(p: &Principal, space: &Space) -> Role {
    match (is_admin(p), space.kind) {
        (true, _) => Role::Admin,
        (false, SpaceKind::Solution) => Role::Owner,
        (false, _) => Role::Personal,
    }
}

/// Роль из реестра → [`Role`] или отказ: ожидание, отклонение, отзыв — 403
/// `solution-access`; нет запроса — 404.
fn access_role(guid: &SolutionGuid, r: Option<SolutionRole>) -> Result<Role, ApiError> {
    let denied = |state| ApiError::SolutionAccess {
        guid: guid.clone(),
        state,
    };
    match r {
        Some(SolutionRole::Owner) => Ok(Role::Owner),
        Some(SolutionRole::Member(a)) => Ok(Role::Member(a)),
        Some(SolutionRole::Pending) => Err(denied("pending")),
        Some(SolutionRole::Rejected) => Err(denied("rejected")),
        Some(SolutionRole::Revoked) => Err(denied("revoked")),
        None => Err(ApiError::NotFound),
    }
}

/// Роль принципала в решении: администратор — `Admin`, токен — по реестру.
pub(crate) async fn solution_role(
    st: &AppState,
    p: &Principal,
    user: &User,
    info: &SolutionInfo,
) -> Result<Role, ApiError> {
    if is_admin(p) {
        return Ok(Role::Admin);
    }
    let r = st.system.solution_role(&info.guid, user.id).await?;
    access_role(&info.guid, r)
}

/// База владельца и пространство решения из реестра. Пространство обязано быть
/// пространством `solution` с этим GUID — иначе 404.
pub async fn solution_space(st: &AppState, info: &SolutionInfo) -> Result<(Db, Space), ApiError> {
    let db = st.users.get(info.owner_id).await?;
    let space = get_space(&db, info.space_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if space.kind != SpaceKind::Solution
        || space.solution_guid.as_deref() != Some(info.guid.as_str())
    {
        tracing::warn!(
            guid = %info.guid,
            owner = %info.owner_id,
            space = %info.space_id,
            "реестр решений указывает на пространство другого вида или GUID"
        );
        return Err(ApiError::NotFound);
    }
    Ok((db, space))
}

/// Область решения из реестра для пользователя запроса.
async fn solution_scope(
    st: &AppState,
    p: &Principal,
    user: User,
    info: &SolutionInfo,
    mode: Mode,
) -> Result<MemScope, ApiError> {
    let role = solution_role(st, p, &user, info).await?;
    let (db, space) = solution_space(st, info).await?;
    authorize_role(st, p, &space, role, mode).await?;
    Ok(MemScope {
        user,
        owner: info.owner_id,
        db,
        space,
        role,
    })
}

/// Область личной базы.
fn personal_scope(p: &Principal, user: User, db: Db, space: Space) -> MemScope {
    MemScope {
        owner: user.id,
        role: personal_role(p, &space),
        user,
        db,
        space,
    }
}

/// Единственное пространство Knowledge служебного пользователя `@team`.
pub(crate) async fn team_scope(
    st: &AppState,
    p: &Principal,
    user: User,
    mode: Mode,
) -> Result<MemScope, ApiError> {
    require_team_scope(p)?;
    let (settings, team, member_role) = st.system.team_access(user.id).await?;
    if !settings.enabled {
        return Err(ApiError::NotFound);
    }
    let team = match team {
        Some(team) => team,
        None => st.system.ensure_team().await?,
    };
    let team_role = if is_admin(p) {
        TeamRole::Moderate
    } else {
        member_role
    };
    if !team_role.can_read() {
        return Err(ApiError::NotFound);
    }
    let db = st.users.get(team.id).await?;
    let space = space_of_kind(&db, SpaceKind::Knowledge).await?;
    let role = Role::Team(team_role);
    authorize_role(st, p, &space, role, mode).await?;
    Ok(MemScope {
        user,
        owner: team.id,
        db,
        space,
        role,
    })
}

/// Пространство по сырой ссылке с проверкой доступа.
pub async fn space_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw: &str,
    mode: Mode,
) -> Result<MemScope, ApiError> {
    let r = SpaceRef::parse(raw)?;
    let user = target_user(st, p, headers).await?;
    match r {
        SpaceRef::Fixed(kind) => {
            let db = st.users.get(user.id).await?;
            let space = space_of_kind(&db, kind).await?;
            authorize(st, p, &space, mode).await?;
            Ok(personal_scope(p, user, db, space))
        }
        SpaceRef::Solution(g) => {
            let info = st
                .system
                .get_solution(&g)
                .await?
                .ok_or(ApiError::NotFound)?;
            solution_scope(st, p, user, &info, mode).await
        }
        SpaceRef::Team => team_scope(st, p, user, mode).await,
        SpaceRef::Id(id) => {
            let db = st.users.get(user.id).await?;
            if let Some(space) = get_space(&db, id).await? {
                authorize(st, p, &space, mode).await?;
                return Ok(personal_scope(p, user, db, space));
            }
            // чужая база — только пространство решения из реестра
            if let Some(info) = st.system.solution_by_space(id).await? {
                return solution_scope(st, p, user, &info, mode).await;
            }
            if scope_allows_team(p) {
                let team = team_scope(st, p, user, mode).await?;
                if team.space.id == id {
                    return Ok(team);
                }
            }
            Err(ApiError::NotFound)
        }
    }
}

/// Чужие решения, в базах владельцев которых ищется узел или вложение: токену — решения с
/// его запросом доступа в любом состоянии (отказ — ошибкой роли), администратору — все
/// решения других владельцев. Область токена (M8.2) здесь не отбирается: найденный по id объект
/// решения вне области получает 403 `token-scope` в `authorize_role`; списки, которые идут по
/// этим решениям, отбирают их сами ([`scope_allows_solution`]).
pub async fn foreign_solutions(
    st: &AppState,
    p: &Principal,
    user: &User,
) -> Result<Vec<(SolutionInfo, Result<Role, ApiError>)>, ApiError> {
    if is_admin(p) {
        return Ok(st
            .system
            .list_solutions()
            .await?
            .into_iter()
            .filter(|i| i.owner_id != user.id)
            .map(|i| (i, Ok(Role::Admin)))
            .collect());
    }
    Ok(st
        .system
        .member_solutions(user.id)
        .await?
        .into_iter()
        .map(|(i, r)| {
            let role = access_role(&i.guid, Some(r));
            (i, role)
        })
        .collect())
}

/// Чужая база не открылась или не читается: решение пропускается с WARN (без текста
/// заметок), ответ строится по остальным базам.
pub fn skip_foreign(info: &SolutionInfo, e: &dyn std::fmt::Display) {
    tracing::warn!(
        owner = %info.owner_id,
        guid = %info.guid,
        error = %e,
        "база владельца решения недоступна: решение пропущено"
    );
}

/// База владельца чужого решения; ошибка открытия — WARN и `None`.
pub async fn owner_db(st: &AppState, info: &SolutionInfo) -> Option<Db> {
    match st.users.get(info.owner_id).await {
        Ok(db) => Some(db),
        Err(e) => {
            skip_foreign(info, &e);
            None
        }
    }
}

/// Объект базы (узел, запись) в доступной принципалу области.
struct Located<T> {
    user: User,
    owner: Id,
    db: Db,
    space: Space,
    item: T,
    role: Role,
}

/// Находит объект по id: сначала в личной базе пользователя, затем в базах владельцев
/// решений, к которым у него есть запрос доступа. Чужой объект принимается, только если он
/// в пространстве решения (иначе 404); сбой чужой базы — пропуск решения с WARN.
/// `get` читает объект из базы, `space_of` отдаёт его пространство, `hidden` — объект
/// принципалу не существует (404 раньше проверки прав и режима: ответ не оракул).
#[allow(clippy::too_many_arguments)]
async fn locate<T>(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    id: Id,
    mode: Mode,
    get: impl AsyncFn(&Db, Id) -> Result<T, StoreError>,
    space_of: impl Fn(&T) -> Id,
    hidden: impl Fn(&T) -> bool,
) -> Result<Located<T>, ApiError> {
    let user = target_user(st, p, headers).await?;
    let db = st.users.get(user.id).await?;
    match get(&db, id).await {
        // скрытый объект своей базы — как отсутствующий: тот же путь по чужим решениям (время
        // ответа и WARN не отличают его от несуществующего id)
        Ok(item) if hidden(&item) => {}
        Ok(item) => {
            let space = get_space(&db, space_of(&item))
                .await?
                .ok_or(ApiError::NotFound)?;
            authorize(st, p, &space, mode).await?;
            return Ok(Located {
                owner: user.id,
                role: personal_role(p, &space),
                user,
                db,
                space,
                item,
            });
        }
        Err(StoreError::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    for (info, role) in foreign_solutions(st, p, &user).await? {
        let Some(odb) = owner_db(st, &info).await else {
            continue;
        };
        let item = match get(&odb, id).await {
            Ok(n) => n,
            Err(StoreError::NotFound) => continue,
            Err(e) => {
                skip_foreign(&info, &e);
                continue;
            }
        };
        // объект владельца вне пространства решения участнику не существует
        if space_of(&item) != info.space_id || hidden(&item) {
            continue;
        }
        let role = role?;
        let (db, space) = match solution_space(st, &info).await {
            Ok(v) => v,
            Err(ApiError::NotFound) => continue,
            Err(e) => {
                skip_foreign(&info, &e);
                continue;
            }
        };
        authorize_role(st, p, &space, role, mode).await?;
        return Ok(Located {
            user,
            owner: info.owner_id,
            db,
            space,
            item,
            role,
        });
    }
    if scope_allows_team(p) {
        let team = match team_scope(st, p, user.clone(), Mode::Read).await {
            Ok(team) => team,
            Err(ApiError::NotFound) => return Err(ApiError::NotFound),
            Err(e) => return Err(e),
        };
        match get(&team.db, id).await {
            Ok(item) if space_of(&item) == team.space.id && !hidden(&item) => {
                authorize_role(st, p, &team.space, team.role, mode).await?;
                return Ok(Located {
                    user,
                    owner: team.owner,
                    db: team.db,
                    space: team.space,
                    item,
                    role: team.role,
                });
            }
            Ok(_) | Err(StoreError::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(ApiError::NotFound)
}

/// Узел по id с проверкой доступа к его пространству. При [`Mode::Write`] — и запрет записи
/// агента в правила проекта по пути найденного узла, живого или удалённого (M9.1, правила
/// проекта §5.3): одна точка для правки, замены, удаления, восстановления, отката, переноса
/// (старый путь), вложений и ребра от узла.
pub async fn node_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw_id: &str,
    mode: Mode,
) -> Result<NodeScope, ApiError> {
    let id = super::parse_id(raw_id)?;
    let l = locate(
        st,
        p,
        headers,
        id,
        mode,
        async |db: &Db, id| get_node(db, id).await,
        |n: &Node| n.space_id,
        |_: &Node| false,
    )
    .await?;
    // Принятый риск: проверка идёт по пути узла здесь, запись — позже, в обработчике. Между
    // ними человек может параллельно перенести заметку в `rules/`, и запись агента пройдёт по
    // старому пути. Агент сам такого окна открыть не может: его собственный перенос в `rules/`
    // закрыт той же проверкой.
    if mode == Mode::Write {
        guard_project_rules(st, p, &l.space, l.role, &l.item.path).await?;
    }
    Ok(NodeScope {
        user: l.user,
        owner: l.owner,
        db: l.db,
        space: l.space,
        node: l.item,
        role: l.role,
    })
}

/// Запись `e` принципалу не существует (M5.5 §7): отчёт — токену (агенту). Ответ — как на
/// несуществующую запись (404, `not_found` элемента, 422 «источник не найден» кэша); проверка
/// идёт раньше прав и режима, иначе 403 токена `ro` выдавал бы существование отчёта.
pub fn hidden_entry(p: &Principal, e: &Entry) -> bool {
    e.kind == EntryKind::Report && !p.is_human()
}

/// Запись журнала по id с проверкой доступа к её пространству: то же правило, что у
/// [`node_scope`] (в чужой базе — только записи пространства решения; Knowledge, Rules и
/// Human владельца участнику не существуют). Скрытая запись ([`hidden_entry`]: отчёт токену)
/// — 404 на любом маршруте, в том числе изменяющем и корзине, раньше проверки прав.
pub async fn entry_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw_id: &str,
    mode: Mode,
) -> Result<EntryScope, ApiError> {
    let id = super::parse_id(raw_id)?;
    let l = locate(
        st,
        p,
        headers,
        id,
        mode,
        async |db: &Db, id| get_entry(db, id).await,
        |e: &Entry| e.space_id,
        |e: &Entry| hidden_entry(p, e),
    )
    .await?;
    Ok(EntryScope {
        user: l.user,
        owner: l.owner,
        db: l.db,
        space: l.space,
        entry: l.item,
        role: l.role,
    })
}

/// Ребро графа по id с проверкой доступа к пространству источника (правило [`node_scope`]).
/// Видимость цели ребра проверяет обработчик ([`graph_spaces`]). При [`Mode::Write`] источник —
/// узел — проверяется запретом правил проекта по его пути (M9.1, правила проекта §5.3: снять
/// связь от правила — изменить правило, как в Rules) **[решение исполнителя M9.1]**: проверка
/// здесь, а не в `DELETE /edges/{id}`, — как у узла в [`node_scope`], одна точка и для будущих
/// маршрутов записи ребра по id.
pub async fn edge_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw_id: &str,
    mode: Mode,
) -> Result<EdgeScope, ApiError> {
    let id = super::parse_id(raw_id)?;
    let l = locate(
        st,
        p,
        headers,
        id,
        mode,
        async |db: &Db, id| get_edge(db, id).await?.ok_or(StoreError::NotFound),
        |e: &EdgeView| e.src_space,
        |_: &EdgeView| false,
    )
    .await?;
    if mode == Mode::Write
        && l.item.src.kind == TargetKind::Node
        && project_rules_applies(p, &l.space)
    {
        // узла-источника нет (стёрт из корзины) — правила нет, проверять нечего
        match get_node(&l.db, l.item.src.id).await {
            Ok(src) => guard_project_rules(st, p, &l.space, l.role, &src.path).await?,
            Err(StoreError::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(EdgeScope {
        user: l.user,
        owner: l.owner,
        db: l.db,
        space: l.space,
        edge: l.item,
        role: l.role,
    })
}

/// Область графа запроса в базе области (`role` из [`MemScope`]/[`NodeScope`]): участнику
/// чужого решения — только пространство решения `space` (Knowledge, Rules, Human, другие
/// решения владельца ему не видны, §11.6); иначе — пространства базы, видимые принципалу
/// (по токену — без Human).
pub async fn graph_spaces(
    p: &Principal,
    db: &Db,
    space: &Space,
    role: Role,
) -> Result<Vec<Id>, ApiError> {
    if matches!(role, Role::Member(_) | Role::Team(_)) {
        return Ok(vec![space.id]);
    }
    Ok(list_spaces(db)
        .await?
        .into_iter()
        .filter(|s| token_can_read(p, s))
        .map(|s| s.id)
        .collect())
}

/// Читаемые области пользователя `user`: личная база (пространства, видимые принципалу)
/// и по базе на каждое одобренное чужое решение (только его пространство).
pub async fn readable_areas(
    st: &AppState,
    p: &Principal,
    user: &User,
) -> Result<Vec<Readable>, ApiError> {
    let db = st.users.get(user.id).await?;
    let spaces = list_spaces(&db)
        .await?
        .into_iter()
        .filter(|s| token_can_read(p, s))
        .collect();
    let mut out = vec![Readable {
        owner: user.id,
        db,
        spaces,
        role: Role::Personal,
    }];
    for (info, role) in st.system.accessible_solutions(user.id).await? {
        let SolutionRole::Member(a) = role else {
            continue;
        };
        // чужое решение вне области токена (M8.2 §1.2) — молча не читается
        if !scope_allows_solution(p, info.guid.as_str()) {
            continue;
        }
        match solution_space(st, &info).await {
            Ok((db, space)) => out.push(Readable {
                owner: info.owner_id,
                db,
                spaces: vec![space],
                role: Role::Member(a),
            }),
            // пространство решения пропало у владельца — решение пропускается
            Err(ApiError::NotFound) => {}
            Err(e) => skip_foreign(&info, &e),
        }
    }
    if scope_allows_team(p) {
        match team_scope(st, p, user.clone(), Mode::Read).await {
            Ok(team) => out.push(Readable {
                owner: team.owner,
                db: team.db,
                spaces: vec![team.space],
                role: team.role,
            }),
            Err(ApiError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Документ вложения, найденный в читаемой области (`/read` `a:|b:|d:`, M5 задача 7).
pub struct AttachmentScope {
    /// Чья база.
    pub owner: Id,
    pub db: Db,
    /// Пространство заметки-владельца.
    pub space: Space,
    pub doc: zam_store::DocFound,
    /// Сколько ещё вложений нашлось по ссылке (у `b:` — другие заметки с тем же блобом).
    pub others: usize,
}

/// Документ вложения по `lookup` в читаемых областях пользователя запроса ([`readable_areas`]:
/// личная база — пространства, видимые принципалу, Human по токену — нет; одобренное чужое
/// решение — только его пространство; администратору — пространства всех чужих решений, как у
/// [`node_scope`]). У `b:` при нескольких вложениях — первое по дате привязки
/// (`others` — сколько ещё). Нет документа, он скрыт, вне области или доступ к решению не одобрен —
/// одинаково `NotFound`, без id владельца и состояния доступа (иначе ответ — оракул). Сбой чужой
/// базы — пропуск с WARN.
pub async fn attachment_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    lookup: zam_store::DocLookup,
) -> Result<AttachmentScope, ApiError> {
    let user = target_user(st, p, headers).await?;
    let blob = matches!(lookup, zam_store::DocLookup::Blob(_));
    let mut best: Option<AttachmentScope> = None;
    let mut total = 0usize;
    let mut areas = readable_areas(st, p, &user).await?;
    // администратору — пространства всех чужих решений, как у `node_scope` (`foreign_solutions`)
    if is_admin(p) {
        for (info, _) in foreign_solutions(st, p, &user).await? {
            if areas
                .iter()
                .any(|a| a.owner == info.owner_id && a.spaces.iter().any(|s| s.id == info.space_id))
            {
                continue;
            }
            match solution_space(st, &info).await {
                Ok((db, space)) => areas.push(Readable {
                    owner: info.owner_id,
                    db,
                    spaces: vec![space],
                    role: Role::Admin,
                }),
                Err(ApiError::NotFound) => {}
                Err(e) => skip_foreign(&info, &e),
            }
        }
    }
    for area in areas {
        let ids = area.spaces.iter().map(|s| s.id).collect();
        let found = match zam_store::find_docs(&area.db, lookup.clone(), ids).await {
            Ok(v) => v,
            Err(e) if area.owner != user.id => {
                tracing::warn!(owner = %area.owner, error = %e, "база владельца решения недоступна: пропущена");
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        total += found.len();
        let Some(doc) = found.into_iter().next() else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|b| doc.created_at < b.doc.created_at)
        {
            let Some(space) = area.spaces.iter().find(|s| s.id == doc.space_id).cloned() else {
                continue;
            };
            best = Some(AttachmentScope {
                owner: area.owner,
                db: area.db,
                space,
                doc,
                others: 0,
            });
        }
        if !blob {
            break;
        }
    }
    let mut b = best.ok_or(ApiError::NotFound)?;
    b.others = total.saturating_sub(1);
    Ok(b)
}

/// Живая запись (удалённая → 404).
pub fn live_entry(s: &EntryScope) -> Result<(), ApiError> {
    match s.entry.deleted_at {
        Some(_) => Err(ApiError::NotFound),
        None => Ok(()),
    }
}

/// Текст 403 удаления и восстановления отчёта не владельцем (ответ владельца 11).
pub const REPORT_TRASH_OWNER_ONLY: &str =
    "удалять и восстанавливать отчёт может только владелец решения в WebUI";

/// Изменяющий маршрут записи (M5.5 §4): у отчёта допустимой правки нет — сессии WebUI 409
/// `/problems/report-immutable` (раньше `If-Match`, тела и вида операции); токену — 404, как
/// у несуществующей записи (отчёт агенту не виден, §7). Токену отчёт не доходит сюда —
/// [`entry_scope`] уже ответил 404 ([`hidden_entry`]); ветка — защита глубины.
pub fn deny_report_mutation(p: &Principal, sc: &EntryScope) -> Result<(), ApiError> {
    if sc.entry.kind != EntryKind::Report {
        return Ok(());
    }
    if p.is_human() {
        Err(ApiError::ReportImmutable)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Корзина отчётов области (`owner`, `role`) — только владельцу решения в его сессии WebUI:
/// пользователь в своей базе (`Role::Owner`) или администратор в своей (`owner` — он сам).
/// Участник `rw`/`ro`, администратор от имени другого и любой токен — 403
/// [`REPORT_TRASH_OWNER_ONLY`] (спецификация §4, §12 п. 5).
pub fn trash_allowed(st: &AppState, p: &Principal, owner: Id, role: Role) -> Result<(), ApiError> {
    let own = match p {
        Principal::User { user_id, .. } => owner == *user_id && role == Role::Owner,
        Principal::Admin { .. } => {
            owner == st.admin_id && matches!(role, Role::Owner | Role::Admin)
        }
        Principal::Token(_) => false,
    };
    if own {
        Ok(())
    } else {
        Err(ApiError::Denied(REPORT_TRASH_OWNER_ONLY.into()))
    }
}

/// Корзина ленты вида, кроме отчётов (`deleted=only`, M7 §5.9 п. 3, решение 30): права
/// восстановления — право записи области `sc`, то же, что [`entry_scope`] с [`Mode::Write`] даёт
/// `DELETE` и `POST …/restore`: токен `ro` и участник `ro` — 403, участник `rw` — видит корзину
/// решения. Корзина отчётов — [`trash_allowed`].
pub async fn trash_feed_allowed(
    st: &AppState,
    p: &Principal,
    sc: &MemScope,
) -> Result<(), ApiError> {
    authorize_role(st, p, &sc.space, sc.role, Mode::Write).await
}

/// `DELETE /entries/{id}` и `POST …/restore`: у отчёта — [`trash_allowed`], у прочих записей —
/// общие права записи (уже проверены [`entry_scope`]). Токену отчёт — 404 ещё в
/// [`entry_scope`]; 403 здесь получают сессии WebUI не владельца.
pub fn report_trash_allowed(st: &AppState, p: &Principal, sc: &EntryScope) -> Result<(), ApiError> {
    if sc.entry.kind != EntryKind::Report {
        return Ok(());
    }
    trash_allowed(st, p, sc.owner, sc.role)
}

/// Живой узел (удалённый → 404).
pub fn live(s: &NodeScope) -> Result<(), ApiError> {
    match s.node.deleted_at {
        Some(_) => Err(ApiError::NotFound),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zam_store::AuthToken;

    fn space(kind: SpaceKind) -> Space {
        Space {
            id: Id::new(),
            kind,
            solution_guid: None,
            name: "x".into(),
        }
    }

    fn token(access: Access) -> Principal {
        Principal::Token(AuthToken {
            token_id: Id::new(),
            user_id: Id::new(),
            access,
            scope: None,
        })
    }

    /// Токен `rw` с ограниченной областью (M8.2).
    fn scoped(solutions: Vec<SolutionGuid>, knowledge: bool) -> Principal {
        Principal::Token(AuthToken {
            token_id: Id::new(),
            user_id: Id::new(),
            access: Access::Rw,
            scope: Some(std::sync::Arc::new(TokenScope {
                solutions,
                knowledge,
                team: false,
            })),
        })
    }

    fn solution(guid: &SolutionGuid, name: &str) -> Space {
        Space {
            id: Id::new(),
            kind: SpaceKind::Solution,
            solution_guid: Some(guid.as_str().to_string()),
            name: name.into(),
        }
    }

    /// Область токена (M8.2 §1.2): решение вне списка и Knowledge без признака — 403
    /// `token-scope` с именем проекта; Rules — любому токену; Human — 404, как раньше; запись
    /// `ro` и Rules без `rules.agent_write` в своём решении — прежние ответы.
    #[test]
    fn token_scope_policy() {
        let (a, b) = (SolutionGuid::new_v7(), SolutionGuid::new_v7());
        let (sa, sb) = (solution(&a, "Альфа"), solution(&b, "Бета"));
        let (k, r, h) = (
            space(SpaceKind::Knowledge),
            space(SpaceKind::Rules),
            space(SpaceKind::Human),
        );
        let only_a = scoped(vec![a.clone()], false);
        let scope_err = |res: Result<(), ApiError>| match res {
            Err(ApiError::TokenScope { detail, guid }) => Some((detail, guid)),
            _ => None,
        };
        for m in [Mode::Read, Mode::Write] {
            assert!(check_access(&only_a, &sa, m, false).is_ok(), "{m:?}");
            let (detail, guid) = scope_err(check_access(&only_a, &sb, m, true)).unwrap();
            assert_eq!(guid.as_ref(), Some(&b));
            assert!(
                detail.starts_with("токен не даёт доступа к проекту «Бета»: нужен токен с этим")
                    && detail.contains("«Аккаунт» → «Мои токены»"),
                "{detail}"
            );
            let (detail, guid) = scope_err(check_access(&only_a, &k, m, true)).unwrap();
            assert_eq!(detail, TOKEN_SCOPE_KNOWLEDGE);
            assert!(guid.is_none());
            assert!(matches!(
                check_access(&only_a, &h, m, true),
                Err(ApiError::NotFound)
            ));
        }
        // Rules — любому токену; запись — по `rules.agent_write`, как раньше
        assert!(check_access(&only_a, &r, Mode::Read, false).is_ok());
        assert!(matches!(
            check_access(&only_a, &r, Mode::Write, false),
            Err(ApiError::Denied(_))
        ));
        assert!(check_access(&only_a, &r, Mode::Write, true).is_ok());
        // Knowledge по признаку
        let with_k = scoped(vec![], true);
        assert!(check_access(&with_k, &k, Mode::Write, false).is_ok());
        assert!(scope_err(check_access(&with_k, &sa, Mode::Read, false)).is_some());
        // фильтры списков
        assert!(token_can_read(&only_a, &sa) && !token_can_read(&only_a, &sb));
        assert!(!token_can_read(&only_a, &k) && token_can_read(&only_a, &r));
        assert!(scope_allows_solution(&only_a, a.as_str()));
        assert!(!scope_allows_solution(&only_a, b.as_str()));
        assert!(!scope_allows_knowledge(&only_a) && scope_allows_knowledge(&with_k));
        // токен «всё» и сессии — без ограничений
        let all = token(Access::Rw);
        let user = Principal::User {
            session_id: "s".into(),
            user_id: Id::new(),
        };
        for p in [&all, &user] {
            assert!(token_can_read(p, &sb) && token_can_read(p, &k));
            assert!(scope_allows_solution(p, b.as_str()) && scope_allows_knowledge(p));
        }
        // имя неизвестно — GUID
        let ApiError::TokenScope { detail, .. } = token_scope_solution_denied(None, b.as_str())
        else {
            panic!("ожидалась TokenScope");
        };
        assert!(detail.contains(b.as_str()), "{detail}");
    }

    #[test]
    fn policy_matrix() {
        let admin = Principal::Admin {
            session_id: "s".into(),
        };
        let (rw, ro) = (token(Access::Rw), token(Access::Ro));
        let h = space(SpaceKind::Human);
        let r = space(SpaceKind::Rules);
        let k = space(SpaceKind::Knowledge);
        let nf = |res: Result<(), ApiError>| matches!(res, Err(ApiError::NotFound));
        let fb = |res: Result<(), ApiError>| matches!(res, Err(ApiError::Forbidden));
        let hint = |res: Result<(), ApiError>| matches!(res, Err(ApiError::Denied(d)) if d == RULES_WRITE_DENIED);
        for m in [Mode::Read, Mode::Write] {
            assert!(nf(check_access(&rw, &h, m, true)));
            assert!(nf(check_access(&ro, &h, m, true)));
            assert!(check_access(&admin, &h, m, false).is_ok());
            assert!(check_access(&admin, &r, m, false).is_ok());
        }
        assert!(check_access(&ro, &k, Mode::Read, false).is_ok());
        assert!(fb(check_access(&ro, &k, Mode::Write, true)));
        assert!(check_access(&rw, &k, Mode::Write, false).is_ok());
        assert!(check_access(&rw, &r, Mode::Read, false).is_ok());
        assert!(hint(check_access(&rw, &r, Mode::Write, false)));
        assert!(check_access(&rw, &r, Mode::Write, true).is_ok());
        assert!(fb(check_access(&ro, &r, Mode::Write, true)));
    }

    #[test]
    fn effective_write_matrix() {
        let admin = Principal::Admin {
            session_id: "s".into(),
        };
        let (rw, ro) = (token(Access::Rw), token(Access::Ro));
        let roles = [
            Role::Personal,
            Role::Owner,
            Role::Member(Access::Rw),
            Role::Member(Access::Ro),
            Role::Admin,
        ];
        for r in roles {
            assert!(effective_write(&admin, r).is_ok(), "{r:?}");
            assert!(
                matches!(effective_write(&ro, r), Err(ApiError::Forbidden)),
                "{r:?}"
            );
        }
        for r in [Role::Personal, Role::Owner, Role::Member(Access::Rw)] {
            assert!(effective_write(&rw, r).is_ok(), "{r:?}");
        }
        // сессия пользователя — как `rw`-токен: режим участника ro запрещает запись
        let user = Principal::User {
            session_id: "s".into(),
            user_id: Id::new(),
        };
        for r in [Role::Personal, Role::Owner, Role::Member(Access::Rw)] {
            assert!(effective_write(&user, r).is_ok(), "{r:?}");
        }
        assert!(matches!(
            effective_write(&user, Role::Member(Access::Ro)),
            Err(ApiError::Denied(_))
        ));
        // свой Human и Rules — человеку доступны
        let h = space(SpaceKind::Human);
        let r = space(SpaceKind::Rules);
        for m in [Mode::Read, Mode::Write] {
            assert!(check_access(&user, &h, m, false).is_ok());
            assert!(check_access(&user, &r, m, false).is_ok());
        }
        assert!(matches!(
            effective_write(&rw, Role::Member(Access::Ro)),
            Err(ApiError::Denied(_))
        ));
    }

    #[test]
    fn team_write_matrix() {
        let admin = Principal::Admin {
            session_id: "s".into(),
        };
        let user = Principal::User {
            session_id: "s".into(),
            user_id: Id::new(),
        };
        for role in [TeamRole::Read, TeamRole::Write] {
            assert!(matches!(
                effective_write(&user, Role::Team(role)),
                Err(ApiError::TeamWrite)
            ));
            assert_eq!(Role::Team(role).access_str(), "ro");
        }
        assert!(effective_write(&user, Role::Team(TeamRole::Moderate)).is_ok());
        assert!(effective_write(&admin, Role::Team(TeamRole::Moderate)).is_ok());
        assert_eq!(Role::Team(TeamRole::Moderate).access_str(), "rw");
        for principal in [token(Access::Ro), token(Access::Rw), scoped(vec![], false)] {
            assert!(matches!(
                effective_write(&principal, Role::Team(TeamRole::Moderate)),
                Err(ApiError::TeamWrite)
            ));
        }
        assert!(matches!(
            require_team_scope(&scoped(vec![], false)),
            Err(ApiError::TokenScope { .. })
        ));
        let mut team_token = TokenScope {
            solutions: vec![],
            knowledge: false,
            team: true,
        };
        assert!(scope_allows_team(&Principal::Token(AuthToken {
            token_id: Id::new(),
            user_id: Id::new(),
            access: Access::Rw,
            scope: Some(std::sync::Arc::new(team_token.clone())),
        })));
        team_token.team = false;
        assert!(!scope_allows_team(&Principal::Token(AuthToken {
            token_id: Id::new(),
            user_id: Id::new(),
            access: Access::Rw,
            scope: Some(std::sync::Arc::new(team_token)),
        })));
    }

    /// Таблица §5.1 (M9.1, правила проекта) без сервера: сессии WebUI и администратор пишут
    /// всегда (участник `ro` — 403 раньше, `effective_write`); токен `rw` с флагом пишет, без
    /// флага — 403 [`PROJECT_RULES_WRITE_DENIED`] в своём решении и `_MEMBER` участнику; токен
    /// `ro` — 403 раньше (`check_access`); похожие папки, вложенная `rules` и другие пространства
    /// — не правила проекта; настройка нужна только токену, решению и пути правила.
    #[test]
    fn guard_project_rules_table() {
        let g = SolutionGuid::new_v7();
        let sol = solution(&g, "Проект");
        let admin = Principal::Admin {
            session_id: "s".into(),
        };
        let user = Principal::User {
            session_id: "s".into(),
            user_id: Id::new(),
        };
        let (rw, ro) = (token(Access::Rw), token(Access::Ro));
        let denied = |res: Result<(), ApiError>, text: &str| match res {
            Err(ApiError::Denied(d)) => d == text,
            _ => false,
        };
        let roles = [
            Role::Owner,
            Role::Member(Access::Rw),
            Role::Member(Access::Ro),
            Role::Admin,
        ];
        for path in ["rules", "rules/a", "rules/a/b"] {
            for flag in [false, true] {
                for role in roles {
                    assert!(
                        check_project_rules(&user, &sol, role, path, flag).is_ok(),
                        "{path} {role:?}"
                    );
                    assert!(
                        check_project_rules(&admin, &sol, role, path, flag).is_ok(),
                        "{path} {role:?}"
                    );
                }
            }
            // токен `rw`: флаг — пишет в своём решении и участником `rw`
            assert!(check_project_rules(&rw, &sol, Role::Owner, path, true).is_ok());
            assert!(check_project_rules(&rw, &sol, Role::Member(Access::Rw), path, true).is_ok());
            // без флага — 403 с подсказкой кандидата; участнику — свой текст
            assert!(
                denied(
                    check_project_rules(&rw, &sol, Role::Owner, path, false),
                    PROJECT_RULES_WRITE_DENIED
                ),
                "{path}"
            );
            assert!(
                denied(
                    check_project_rules(&rw, &sol, Role::Member(Access::Rw), path, false),
                    PROJECT_RULES_WRITE_DENIED_MEMBER
                ),
                "{path}"
            );
            assert!(project_rules_guarded(&rw, &sol, path));
        }
        // участник `ro` в WebUI и токен `ro` — 403 раньше, как прежде
        assert!(matches!(
            effective_write(&user, Role::Member(Access::Ro)),
            Err(ApiError::Denied(d)) if d != PROJECT_RULES_WRITE_DENIED_MEMBER
        ));
        assert!(matches!(
            check_access(&ro, &sol, Mode::Write, false),
            Err(ApiError::Forbidden)
        ));
        assert!(matches!(
            check_access(&ro, &sol, Mode::Write, true),
            Err(ApiError::Forbidden)
        ));
        // не правила проекта: похожие имена, вложенная `rules` — пишет без флага
        for path in [
            "Rules/a",
            "rules-old/a",
            "правила/a",
            "a/rules/b",
            "rules /a",
        ] {
            assert!(
                check_project_rules(&rw, &sol, Role::Owner, path, false).is_ok(),
                "{path}"
            );
            assert!(!project_rules_guarded(&rw, &sol, path), "{path}");
        }
        // `rules/…` другого пространства — не правила проекта
        for kind in [SpaceKind::Knowledge, SpaceKind::Rules, SpaceKind::Human] {
            let s = space(kind);
            assert!(check_project_rules(&rw, &s, Role::Personal, "rules/a", false).is_ok());
            assert!(!project_rules_guarded(&rw, &s, "rules/a"));
        }
        // настройка не нужна сессиям WebUI
        assert!(!project_rules_guarded(&user, &sol, "rules/a"));
        assert!(!project_rules_guarded(&admin, &sol, "rules/a"));
        assert!(project_rules_applies(&rw, &sol) && !project_rules_applies(&user, &sol));
    }

    /// Асинхронный guard действительно читает `rules.agent_write` из системной базы на каждом
    /// применимом запросе: умолчание запрещает, включение разрешает, выключение снова запрещает.
    #[tokio::test]
    async fn guard_project_rules_async_setting() {
        let dir = crate::test_util::dir_in_target("guard-project-rules-setting");
        let dd = zam_store::DataDir::open(&dir).unwrap();
        let system = zam_store::SystemStore::open(&dd).unwrap();
        let sol = solution(&SolutionGuid::new_v7(), "Проект");
        let rw = token(Access::Rw);
        let call = || guard_project_rules_with(&system, &rw, &sol, Role::Owner, "rules/a");
        assert!(matches!(call().await, Err(ApiError::Denied(_))));
        system.set_setting(RULES_AGENT_WRITE, &true).await.unwrap();
        assert!(call().await.is_ok());
        system.set_setting(RULES_AGENT_WRITE, &false).await.unwrap();
        assert!(matches!(call().await, Err(ApiError::Denied(_))));
        // Неприменимый путь не зависит от значения настройки.
        assert!(
            guard_project_rules_with(&system, &rw, &sol, Role::Owner, "docs/a")
                .await
                .is_ok()
        );
    }

    /// Тексты отказа — дословно из спецификации (§5.2).
    #[test]
    fn project_rules_denied_texts() {
        assert_eq!(
            PROJECT_RULES_WRITE_DENIED,
            "запись в правила проекта (rules/ решения) агенту закрыта (rules.agent_write = \
             false): предложите правило проекта: memory_write {path: \"solution:/rules/<путь>\", \
             content, candidate: {reason, scope: \"project\"}} (REST — POST /proposals {scope: \
             \"project\"}, CLI — zam rules candidate --project); решает человек"
        );
        assert_eq!(
            PROJECT_RULES_WRITE_DENIED_MEMBER,
            "запись в правила проекта (rules/ решения) агенту закрыта (rules.agent_write = \
             false): правило проекта чужого решения пишет человек в WebUI"
        );
    }

    #[test]
    fn access_role_states() {
        let g = SolutionGuid::new_v7();
        let state = |r| match access_role(&g, Some(r)) {
            Err(ApiError::SolutionAccess { state, .. }) => state,
            _ => "ok",
        };
        assert_eq!(state(SolutionRole::Pending), "pending");
        assert_eq!(state(SolutionRole::Rejected), "rejected");
        assert_eq!(state(SolutionRole::Revoked), "revoked");
        assert!(matches!(access_role(&g, None), Err(ApiError::NotFound)));
        assert_eq!(
            access_role(&g, Some(SolutionRole::Member(Access::Ro))).unwrap(),
            Role::Member(Access::Ro)
        );
    }

    #[test]
    fn space_ref_forms() {
        assert_eq!(
            SpaceRef::parse("rules").unwrap(),
            SpaceRef::Fixed(SpaceKind::Rules)
        );
        assert_eq!(SpaceRef::parse("team").unwrap(), SpaceRef::Team);
        let g = "0B3C2A8E-6F1D-4C5E-9A7B-1D2E3F405162";
        assert_eq!(
            SpaceRef::parse(g).unwrap(),
            SpaceRef::Solution(g.to_lowercase().parse().unwrap())
        );
        let id = Id::new();
        assert_eq!(SpaceRef::parse(&id.to_string()).unwrap(), SpaceRef::Id(id));
        for bad in ["Rules", "solution", "0b3c2a8e6f1d4c5e9a7b1d2e3f405162", ""] {
            assert!(
                matches!(SpaceRef::parse(bad), Err(ApiError::NotFound)),
                "{bad}"
            );
        }
    }
}
