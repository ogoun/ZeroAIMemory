//! `system.db`: пользователи, токены, веб-сессии, аудит, настройки (§6.2 ТЗ).
//! Реестр решений и доступ участников — в [`crate::access`].

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::{SignedDuration, Span, Timestamp};
use rand::TryRngCore;
use rand::rngs::OsRng;
use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicI64, Ordering};
use zam_core::{Id, SolutionGuid, generate_token, hash_token};

use crate::time::{conv_err, fmt_ts, ts_at, ts_opt};
use crate::{DataDir, Db, Migration, StoreError};

/// Миграции `system.db`.
pub static SYSTEM_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("../migrations/system/0001_init.sql"),
        rebuild: false,
    },
    Migration {
        version: 2,
        sql: include_str!("../migrations/system/0002_index_skipped.sql"),
        rebuild: false,
    },
    Migration {
        version: 3,
        sql: include_str!("../migrations/system/0003_solutions.sql"),
        rebuild: false,
    },
    Migration {
        version: 4,
        sql: include_str!("../migrations/system/0004_human_tokens.sql"),
        rebuild: false,
    },
    Migration {
        version: 5,
        sql: include_str!("../migrations/system/0005_vault_keys.sql"),
        rebuild: false,
    },
    Migration {
        version: 6,
        sql: include_str!("../migrations/system/0006_user_passwords.sql"),
        rebuild: false,
    },
    Migration {
        version: 7,
        sql: include_str!("../migrations/system/0007_user_settings.sql"),
        rebuild: false,
    },
    Migration {
        version: 8,
        sql: include_str!("../migrations/system/0008_token_scope.sql"),
        rebuild: false,
    },
    Migration {
        version: 9,
        sql: include_str!("../migrations/system/0009_team.sql"),
        rebuild: false,
    },
];

/// База пользователя, исключённая из пересборки векторного индекса (`index_skipped`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedIndex {
    pub user_id: Id,
    pub error: String,
    pub attempts: u32,
    pub skipped_at: Timestamp,
}

/// Срок простоя веб-сессии WebUI (M8.10 §17.6б п. 2): сессия кончается после 7 суток без запросов.
pub const SESSION_IDLE: SignedDuration = SignedDuration::from_hours(7 * 24);
/// Абсолютный предел веб-сессии от входа (30 суток): продление его не превышает. Его же берёт
/// `Max-Age` cookie сессии (`zam-server`, `auth/admin.rs`).
pub const SESSION_MAX: SignedDuration = SignedDuration::from_hours(30 * 24);
/// Продление срока веб-сессии ([`SystemStore::get_web_session`]) — не чаще раза в 10 мин на
/// сессию, по образцу `LAST_USED_THROTTLE_SECS` у токенов.
pub const SESSION_RENEW_EVERY: SignedDuration = SignedDuration::from_mins(10);
/// Не чаще одного обновления `last_used_at`/`last_ip` на токен.
const LAST_USED_THROTTLE_SECS: i64 = 60;

/// Вид базы пользователя.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserKind {
    Person,
    Team,
}

impl ToSql for UserKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            UserKind::Person => "person",
            UserKind::Team => "team",
        }
        .into())
    }
}

impl FromSql for UserKind {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        match v.as_str()? {
            "person" => Ok(UserKind::Person),
            "team" => Ok(UserKind::Team),
            other => Err(rusqlite::types::FromSqlError::Other(
                format!("неизвестный вид пользователя: {other}").into(),
            )),
        }
    }
}

/// Роль пользователя в общей памяти команды.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    None,
    Read,
    Write,
    Moderate,
}

impl TeamRole {
    pub fn as_str(self) -> &'static str {
        match self {
            TeamRole::None => "none",
            TeamRole::Read => "read",
            TeamRole::Write => "write",
            TeamRole::Moderate => "moderate",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::None, Self::Read, Self::Write, Self::Moderate]
            .into_iter()
            .find(|role| role.as_str() == value)
    }

    pub fn can_read(self) -> bool {
        self >= TeamRole::Read
    }

    pub fn can_propose(self) -> bool {
        self >= TeamRole::Write
    }

    pub fn can_moderate(self) -> bool {
        self >= TeamRole::Moderate
    }
}

/// Настройки единственной общей памяти команды (`system.db/settings`, ключ `team`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamSettings {
    pub rev: u64,
    pub enabled: bool,
    pub name: String,
    pub default_role: TeamRole,
    pub review_all: bool,
}

impl Default for TeamSettings {
    fn default() -> Self {
        Self {
            rev: 0,
            enabled: false,
            name: "Команда".into(),
            default_role: TeamRole::Write,
            review_all: false,
        }
    }
}

/// Пользователь и его действующая роль в команде.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamMember {
    pub user: Id,
    pub name: String,
    pub role: TeamRole,
    pub explicit: bool,
}

impl ToSql for TeamRole {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for TeamRole {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::parse(v.as_str()?)
            .ok_or_else(|| rusqlite::types::FromSqlError::Other("неизвестная роль команды".into()))
    }
}

/// Пользователь или служебная база команды.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Id,
    pub name: String,
    pub is_admin: bool,
    pub created_at: Timestamp,
    pub disabled_at: Option<Timestamp>,
    /// Пароль входа в WebUI задан (§11.4); сам хэш наружу не отдаётся.
    pub has_password: bool,
    /// При следующем входе пользователь обязан сменить пароль.
    pub must_change_password: bool,
    pub kind: UserKind,
}

/// Режим доступа токена или участника решения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Rw,
    Ro,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::Rw => "rw",
            Access::Ro => "ro",
        }
    }
}

impl ToSql for Access {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for Access {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        match v.as_str()? {
            "rw" => Ok(Access::Rw),
            "ro" => Ok(Access::Ro),
            other => Err(rusqlite::types::FromSqlError::Other(
                format!("неизвестный режим доступа: {other}").into(),
            )),
        }
    }
}

/// Ограниченная область токена (M8.2 §1.1, колонка `tokens.scope`): решения по
/// `agent_solution_id` и признак глобальной области Knowledge. Rules и права записи решает
/// политика сервера; токен без области (`None`) — «всё», в том числе проекты, созданные после
/// выпуска. Задаётся только при выпуске (изменить — выпустить новый токен и отозвать старый).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenScope {
    /// Решения (свои и общие), к которым токен даёт доступ; без повторов.
    pub solutions: Vec<SolutionGuid>,
    /// Глобальная область Knowledge (и записи личного Vault, `scope = 'knowledge'`).
    pub knowledge: bool,
    /// Предложения в общую память команды.
    #[serde(default)]
    pub team: bool,
}

impl TokenScope {
    /// Решение `guid` (строка пространства или реестра) — в области; не GUID — нет.
    pub fn allows_solution(&self, guid: &str) -> bool {
        guid.parse::<SolutionGuid>()
            .is_ok_and(|g| self.solutions.contains(&g))
    }

    /// Область «ни к чему»: без решений, Knowledge и команды (такой выпуск — 400 у сервера).
    pub fn is_empty(&self) -> bool {
        self.solutions.is_empty() && !self.knowledge && !self.team
    }

    /// JSON колонки `tokens.scope`.
    fn to_column(&self) -> Result<String, StoreError> {
        serde_json::to_string(self).map_err(json_err)
    }

    /// Разбор колонки `tokens.scope` (столбец `idx`); повреждённый JSON — ошибка чтения
    /// (fail-closed: токен с нечитаемой областью не получает «всё»).
    fn from_column(raw: Option<String>, idx: usize) -> rusqlite::Result<Option<TokenScope>> {
        raw.map(|s| serde_json::from_str::<TokenScope>(&s).map_err(|e| conv_err(idx, e)))
            .transpose()
    }
}

/// Описание токена (без секрета).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInfo {
    pub id: Id,
    pub user_id: Id,
    pub name: String,
    pub prefix: String,
    pub access: Access,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    pub last_ip: Option<String>,
    pub revoked_at: Option<Timestamp>,
    /// Область токена (M8.2 §1.1); `None` — «всё».
    pub scope: Option<TokenScope>,
}

/// Результат успешной проверки токена. `scope` — область токена (M8.2 §1.1; `None` — «всё»),
/// в `Arc`: принципал запроса клонируется дёшево.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthToken {
    pub token_id: Id,
    pub user_id: Id,
    pub access: Access,
    pub scope: Option<std::sync::Arc<TokenScope>>,
}

/// Веб-сессия WebUI (идентификатор сессии в ответ не входит).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSession {
    /// Пользователь сессии (§11.4); `None` — сессия администратора.
    pub user_id: Option<Id>,
    pub csrf_token: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub ip: Option<String>,
}

/// Запись аудита.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditRow {
    pub id: i64,
    pub ts: Timestamp,
    pub actor: String,
    pub user_id: Option<Id>,
    pub action: String,
    pub target: Option<String>,
    pub ip: Option<String>,
    pub details: serde_json::Value,
}

/// Действие в фильтре аудита (M7.4 §7.6 п. 1): точное или префикс (`user.*` — `user.`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditAction {
    Exact(String),
    Prefix(String),
}

/// Фильтр [`SystemStore::list_audit_filtered`]: `before` — курсор (id строго меньше), `user` —
/// пользователь записи, `since`/`until` — период по времени записи (`until` исключительно).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuditFilter {
    pub limit: u32,
    pub before: Option<i64>,
    pub action: Option<AuditAction>,
    pub user: Option<Id>,
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
}

/// Хранилище `system.db`; дёшево клонируется.
#[derive(Clone, Debug)]
pub struct SystemStore {
    pub(crate) db: Db,
}

fn user_row(r: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        name: r.get(1)?,
        is_admin: r.get(2)?,
        created_at: ts_at(r, 3)?,
        disabled_at: ts_opt(r, 4)?,
        has_password: r.get(5)?,
        must_change_password: r.get(6)?,
        kind: r.get(7)?,
    })
}

const USER_COLS: &str = "id, name, is_admin, created_at, disabled_at, password_hash IS NOT NULL, must_change_password, kind";

fn token_row(r: &Row) -> rusqlite::Result<TokenInfo> {
    Ok(TokenInfo {
        id: r.get(0)?,
        user_id: r.get(1)?,
        name: r.get(2)?,
        prefix: r.get(3)?,
        access: r.get(4)?,
        created_at: ts_at(r, 5)?,
        last_used_at: ts_opt(r, 6)?,
        last_ip: r.get(7)?,
        revoked_at: ts_opt(r, 8)?,
        scope: TokenScope::from_column(r.get(9)?, 9)?,
    })
}

const TOKEN_COLS: &str =
    "id, user_id, name, prefix, access, created_at, last_used_at, last_ip, revoked_at, scope";

pub(crate) fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
}

pub(crate) fn json_err(e: serde_json::Error) -> StoreError {
    StoreError::Corrupt(format!("некорректный JSON: {e}"))
}

/// 32 случайных байта ОС в base64url без заполнения.
fn random_b64() -> String {
    let mut b = [0u8; 32];
    OsRng
        .try_fill_bytes(&mut b)
        .expect("источник случайности ОС");
    URL_SAFE_NO_PAD.encode(b)
}

/// Новый срок живой веб-сессии при запросе в `now` (M8.10 §17.6б п. 2):
/// `min(now + SESSION_IDLE, created_at + SESSION_MAX)`, если с прошлого продления прошло не
/// меньше [`SESSION_RENEW_EVERY`] и срок от этого растёт; иначе `None`. Момент прошлого
/// продления — `expires_at - SESSION_IDLE` (у сессии прежнего выпуска, 12 ч от входа, он в
/// прошлом дальше, чем на 10 мин: продлевается первым же запросом). Истёкшую сессию
/// (`expires_at <= now`) не продлевает; дальше `created_at + SESSION_MAX` — никогда.
pub(crate) fn renewed_expiry(
    created_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
) -> Option<Timestamp> {
    if expires_at <= now {
        return None;
    }
    let idle = now.checked_add(SESSION_IDLE).ok()?;
    if idle.duration_since(expires_at) < SESSION_RENEW_EVERY {
        return None;
    }
    let next = idle.min(created_at.checked_add(SESSION_MAX).ok()?);
    (next > expires_at).then_some(next)
}

/// Последнее предупреждение о сбое записи продления веб-сессии (Unix-секунды).
static RENEW_WARNED_AT: AtomicI64 = AtomicI64::new(i64::MIN);

/// Пора ли предупредить о сбое записи продления: не чаще раза в [`SESSION_RENEW_EVERY`] на
/// процесс, прочие — `debug`. Постоянный сбой (диск полон, база только на чтение) повторяется на
/// каждом запросе каждой сессии: продление не записалось, следующий запрос пробует снова.
fn renew_warn_due(now: Timestamp) -> bool {
    let at = now.as_second();
    let last = RENEW_WARNED_AT.load(Ordering::Relaxed);
    at.saturating_sub(last) >= SESSION_RENEW_EVERY.as_secs()
        && RENEW_WARNED_AT
            .compare_exchange(last, at, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// Пишет запись аудита в транзакции вызывающего (действие и его аудит — атомарно).
/// `details` не должен содержать секретов.
pub(crate) fn audit_tx(
    c: &Connection,
    actor: &str,
    user_id: Option<Id>,
    action: &str,
    target: Option<&str>,
    ip: Option<&str>,
    details: &serde_json::Value,
) -> Result<(), StoreError> {
    let details = serde_json::to_string(details).map_err(json_err)?;
    c.execute(
        "INSERT INTO audit (ts, actor, user_id, action, target, ip, details)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            fmt_ts(crate::time::now()),
            actor,
            user_id,
            action,
            target,
            ip,
            details
        ],
    )?;
    Ok(())
}

/// Запись аудита в закрытый файл `system.db` без миграций (`zam-server rollback`, M7.4 §7.2
/// п. 5: база может быть откачена к старой схеме, мигратор этой сборки её снова обновил бы;
/// таблица `audit` — с 0001).
pub fn audit_closed(
    path: &std::path::Path,
    actor: &str,
    action: &str,
    details: &serde_json::Value,
) -> Result<(), StoreError> {
    let c = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    audit_tx(&c, actor, None, action, None, None, details)
}

impl SystemStore {
    /// Открывает `system.db` в каталоге данных.
    pub fn open(dir: &DataDir) -> Result<SystemStore, StoreError> {
        let opts = crate::DbOptions {
            backup_flag: Some(crate::backup::backup_flag_path(dir.root())),
            ..crate::DbOptions::default()
        };
        Ok(SystemStore {
            db: Db::open_with(&dir.system_db(), SYSTEM_MIGRATIONS, opts)?,
        })
    }

    /// Удаляет все сессии входа в WebUI (`restore`, M6 §12б.3: cookie старой машины на новой
    /// не действуют); число удалённых.
    pub async fn clear_web_sessions(&self) -> Result<u64, StoreError> {
        self.db
            .write(|tx| Ok(tx.execute("DELETE FROM web_sessions", [])? as u64))
            .await
    }

    /// Проверка доступности `system.db` (для `/ready`).
    pub async fn ping(&self) -> Result<(), StoreError> {
        self.db
            .read(|c| {
                Ok(c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
                    .map(|_| ())?)
            })
            .await
    }

    // ---- пользователи ----

    pub async fn create_user(&self, name: &str, is_admin: bool) -> Result<User, StoreError> {
        if name.trim_start().starts_with('@') {
            return Err(StoreError::BadInput(
                "имя пользователя не может начинаться с @".into(),
            ));
        }
        let name = name.to_string();
        self.db
            .write(move |tx| {
                let u = User {
                    id: Id::new(),
                    name,
                    is_admin,
                    created_at: crate::time::now(),
                    disabled_at: None,
                    has_password: false,
                    must_change_password: false,
                    kind: UserKind::Person,
                };
                tx.execute(
                    "INSERT INTO users (id, name, is_admin, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![u.id, u.name, u.is_admin, fmt_ts(u.created_at)],
                )
                .map_err(|e| {
                    if is_unique_violation(&e) {
                        StoreError::Conflict(format!("пользователь «{}» уже существует", u.name))
                    } else {
                        e.into()
                    }
                })?;
                Ok(u)
            })
            .await
    }

    pub async fn list_users(&self) -> Result<Vec<User>, StoreError> {
        self.db
            .read(|c| {
                let mut st = c.prepare(&format!(
                    "SELECT {USER_COLS} FROM users WHERE kind = 'person' ORDER BY id"
                ))?;
                Ok(st.query_map([], user_row)?.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Все базы, включая служебную базу общей памяти команды.
    pub async fn list_bases(&self) -> Result<Vec<User>, StoreError> {
        self.db
            .read(|c| {
                let mut st = c.prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY id"))?;
                Ok(st.query_map([], user_row)?.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Создаёт единственную служебную базу команды и назначает администратору модерацию.
    pub async fn ensure_team(&self) -> Result<User, StoreError> {
        self.db
            .write(|tx| {
                let now = fmt_ts(crate::time::now());
                let existing = tx
                    .query_row(
                        &format!("SELECT {USER_COLS} FROM users WHERE kind = 'team' LIMIT 1"),
                        [],
                        user_row,
                    )
                    .optional()?;
                let team = match existing {
                    Some(team) => team,
                    None => {
                        let team = User {
                            id: Id::new(),
                            name: "@team".into(),
                            is_admin: false,
                            created_at: crate::time::now(),
                            disabled_at: None,
                            has_password: false,
                            must_change_password: false,
                            kind: UserKind::Team,
                        };
                        tx.execute(
                            "INSERT INTO users (id, name, is_admin, created_at, kind)
                             VALUES (?1, ?2, 0, ?3, 'team')",
                            params![team.id, team.name, now],
                        )?;
                        team
                    }
                };
                if let Some(admin) = tx
                    .query_row(
                        "SELECT id FROM users WHERE is_admin = 1 AND kind = 'person'
                         ORDER BY created_at, id LIMIT 1",
                        [],
                        |row| row.get::<_, Id>(0),
                    )
                    .optional()?
                {
                    tx.execute(
                        "INSERT INTO team_members (user_id, role, updated_at, updated_by)
                         VALUES (?1, 'moderate', ?2, ?1)
                         ON CONFLICT(user_id) DO NOTHING",
                        params![admin, now],
                    )?;
                }
                Ok(team)
            })
            .await
    }

    pub async fn team_access(
        &self,
        user_id: Id,
    ) -> Result<(TeamSettings, Option<User>, TeamRole), StoreError> {
        self.db
            .read(move |c| {
                let mut st = c.prepare_cached(&format!(
                    "SELECT (SELECT value FROM settings WHERE key = 'team'), u.*,
                            (SELECT role FROM team_members WHERE user_id = ?1)
                     FROM (SELECT 1) AS one
                     LEFT JOIN (
                         SELECT {USER_COLS} FROM users WHERE kind = 'team' LIMIT 1
                     ) AS u ON 1 = 1"
                ))?;
                let (raw, team, role) = st.query_row([user_id], |r| {
                    let raw = r.get::<_, Option<String>>(0)?;
                    let team = match r.get::<_, Option<Id>>(1)? {
                        Some(id) => Some(User {
                            id,
                            name: r.get(2)?,
                            is_admin: r.get(3)?,
                            created_at: ts_at(r, 4)?,
                            disabled_at: ts_opt(r, 5)?,
                            has_password: r.get(6)?,
                            must_change_password: r.get(7)?,
                            kind: r.get(8)?,
                        }),
                        None => None,
                    };
                    Ok((raw, team, r.get::<_, Option<TeamRole>>(9)?))
                })?;
                let settings: TeamSettings = raw
                    .map(|s| serde_json::from_str(&s).map_err(json_err))
                    .transpose()?
                    .unwrap_or_default();
                let role = role.unwrap_or(settings.default_role);
                Ok((settings, team, role))
            })
            .await
    }

    pub async fn team_user(&self) -> Result<Option<User>, StoreError> {
        self.db
            .read(|c| {
                Ok(c.query_row(
                    &format!("SELECT {USER_COLS} FROM users WHERE kind = 'team' LIMIT 1"),
                    [],
                    user_row,
                )
                .optional()?)
            })
            .await
    }

    /// Действующая роль: явная строка `none` отличается от отсутствия строки.
    pub async fn team_role(
        &self,
        user_id: Id,
        default_role: TeamRole,
    ) -> Result<TeamRole, StoreError> {
        self.db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT role FROM team_members WHERE user_id = ?1",
                    [user_id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(default_role))
            })
            .await
    }

    pub async fn set_team_role(
        &self,
        user_id: Id,
        role: TeamRole,
        updated_by: Id,
    ) -> Result<(), StoreError> {
        self.db
            .write(move |tx| {
                let changed = tx.execute(
                    "INSERT INTO team_members (user_id, role, updated_at, updated_by)
                     SELECT id, ?2, ?3, ?4 FROM users WHERE id = ?1 AND kind = 'person'
                     ON CONFLICT(user_id) DO UPDATE SET role = excluded.role,
                         updated_at = excluded.updated_at, updated_by = excluded.updated_by",
                    params![user_id, role, fmt_ts(crate::time::now()), updated_by],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound);
                }
                Ok(())
            })
            .await
    }

    pub async fn team_members(
        &self,
        default_role: TeamRole,
    ) -> Result<Vec<TeamMember>, StoreError> {
        self.db
            .read(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT u.id, u.name, m.role, m.user_id IS NOT NULL
                     FROM users u LEFT JOIN team_members m ON m.user_id = u.id
                     WHERE u.kind = 'person' ORDER BY u.name, u.id",
                )?;
                let rows = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Id>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<TeamRole>>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                })?;
                Ok(rows
                    .map(|r| {
                        let (user, name, explicit_role, explicit) = r?;
                        Ok(TeamMember {
                            user,
                            name,
                            role: explicit_role.unwrap_or(default_role),
                            explicit,
                        })
                    })
                    .collect::<Result<Vec<_>, rusqlite::Error>>()?)
            })
            .await
    }

    pub async fn get_user(&self, id: Id) -> Result<Option<User>, StoreError> {
        self.db
            .read(move |c| {
                Ok(c.query_row(
                    &format!("SELECT {USER_COLS} FROM users WHERE id = ?1"),
                    [id],
                    user_row,
                )
                .optional()?)
            })
            .await
    }

    /// Блокирует или разблокирует пользователя; нет такого — `NotFound`.
    pub async fn set_user_disabled(&self, id: Id, disabled: bool) -> Result<(), StoreError> {
        self.db
            .write(move |tx| {
                let at = disabled.then(|| fmt_ts(crate::time::now()));
                let n = tx.execute(
                    "UPDATE users SET disabled_at = ?2 WHERE id = ?1",
                    params![id, at],
                )?;
                if n == 0 {
                    return Err(StoreError::NotFound);
                }
                // отключение (и мягкое удаление) закрывает веб-сессии пользователя сразу:
                // повторное включение не оживляет старую cookie
                if disabled {
                    tx.execute("DELETE FROM web_sessions WHERE user_id = ?1", [id])?;
                }
                Ok(())
            })
            .await
    }

    /// Переименовывает пользователя; нет такого — `NotFound`, занятое имя — `Conflict`.
    pub async fn rename_user(&self, id: Id, name: &str) -> Result<(), StoreError> {
        if name.trim_start().starts_with('@') {
            return Err(StoreError::BadInput(
                "имя пользователя не может начинаться с @".into(),
            ));
        }
        let name = name.to_string();
        self.db
            .write(move |tx| {
                let n = tx
                    .execute(
                        "UPDATE users SET name = ?2 WHERE id = ?1",
                        params![id, name],
                    )
                    .map_err(|e| {
                        if is_unique_violation(&e) {
                            StoreError::Conflict(format!("пользователь «{name}» уже существует"))
                        } else {
                            e.into()
                        }
                    })?;
                if n == 0 {
                    return Err(StoreError::NotFound);
                }
                Ok(())
            })
            .await
    }

    /// Первый (по времени создания) администратор.
    pub async fn admin_user(&self) -> Result<Option<User>, StoreError> {
        self.db
            .read(|c| {
                Ok(c.query_row(
                    &format!(
                        "SELECT {USER_COLS} FROM users WHERE is_admin = 1 ORDER BY id LIMIT 1"
                    ),
                    [],
                    user_row,
                )
                .optional()?)
            })
            .await
    }

    // ---- пароли входа в WebUI (§11.4) ----

    /// Кандидаты входа по имени без учёта регистра (Unicode): пользователи с заданным
    /// паролем и их хэши; точное совпадение имени — первым. Решение о входе — у вызывающего.
    pub async fn login_candidates(&self, login: &str) -> Result<Vec<(User, String)>, StoreError> {
        let want = login.trim().to_lowercase();
        let exact = login.trim().to_string();
        let mut found: Vec<(User, String)> = self
            .db
            .read(|c| {
                let mut st = c.prepare(&format!(
                    "SELECT {USER_COLS}, password_hash FROM users
                     WHERE password_hash IS NOT NULL ORDER BY id"
                ))?;
                let rows = st.query_map([], |r| Ok((user_row(r)?, r.get::<_, String>(8)?)))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await?;
        found.retain(|(u, _)| u.name.to_lowercase() == want);
        found.sort_by_key(|(u, _)| u.name != exact);
        Ok(found)
    }

    /// Хэш пароля пользователя (`None` — вход закрыт); нет пользователя — `NotFound`.
    pub async fn password_hash(&self, id: Id) -> Result<Option<String>, StoreError> {
        self.db
            .read(move |c| {
                c.query_row("SELECT password_hash FROM users WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(StoreError::NotFound)
            })
            .await
    }

    /// Задаёт (`Some`) или стирает (`None`) хэш пароля и признак обязательной смены; веб-сессии
    /// пользователя, кроме `keep` (открытый id cookie), закрываются. Нет пользователя —
    /// `NotFound`.
    pub async fn set_password(
        &self,
        id: Id,
        hash: Option<String>,
        must_change: bool,
        keep: Option<&str>,
    ) -> Result<(), StoreError> {
        let keep = keep.map(hash_token);
        self.db
            .write(move |tx| {
                let n = tx.execute(
                    "UPDATE users SET password_hash = ?2, must_change_password = ?3 WHERE id = ?1",
                    params![id, hash, must_change && hash.is_some()],
                )?;
                if n == 0 {
                    return Err(StoreError::NotFound);
                }
                tx.execute(
                    "DELETE FROM web_sessions WHERE user_id = ?1 AND (?2 IS NULL OR id <> ?2)",
                    params![id, keep],
                )?;
                Ok(())
            })
            .await
    }

    // ---- токены ----

    /// Выпускает токен на всё ([`Self::issue_token_scoped`] без области).
    pub async fn issue_token(
        &self,
        user: Id,
        name: &str,
        access: Access,
    ) -> Result<(TokenInfo, String), StoreError> {
        self.issue_token_scoped(user, name, access, None).await
    }

    /// Выпускает токен с областью `scope` (`None` — «всё», M8.2 §1.1); открытый текст
    /// возвращается один раз, в БД — только sha256. Область проверяет вызывающий (решения
    /// доступны пользователю, область не пуста). Любой токен — агентский (§11.4): колонка
    /// `tokens.human` (M3) получает значение по умолчанию 0 и не читается.
    pub async fn issue_token_scoped(
        &self,
        user: Id,
        name: &str,
        access: Access,
        scope: Option<TokenScope>,
    ) -> Result<(TokenInfo, String), StoreError> {
        let name = name.to_string();
        let scope_col = scope.as_ref().map(TokenScope::to_column).transpose()?;
        let nt = generate_token();
        let plain = nt.plaintext.clone();
        let info = self
            .db
            .write(move |tx| {
                let exists = tx
                    .query_row("SELECT 1 FROM users WHERE id = ?1", [user], |_| Ok(()))
                    .optional()?
                    .is_some();
                if !exists {
                    return Err(StoreError::NotFound);
                }
                let info = TokenInfo {
                    id: Id::new(),
                    user_id: user,
                    name,
                    prefix: nt.prefix,
                    access,
                    created_at: crate::time::now(),
                    last_used_at: None,
                    last_ip: None,
                    revoked_at: None,
                    scope,
                };
                tx.execute(
                    "INSERT INTO tokens (id, user_id, name, prefix, secret_hash, access, created_at,
                                         scope)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        info.id,
                        info.user_id,
                        info.name,
                        info.prefix,
                        nt.secret_hash,
                        info.access,
                        fmt_ts(info.created_at),
                        scope_col
                    ],
                )?;
                Ok(info)
            })
            .await?;
        Ok((info, plain))
    }

    /// Префиксы неотозванных токенов, выпущенных человеческими в M3 (`tokens.human = 1`), по
    /// порядку id: с M4 флаг упразднён и не читается — сервер один раз пишет о них WARN при
    /// старте (§11.4). Префикс — не секрет (отображается в списке токенов).
    pub async fn legacy_human_token_prefixes(&self) -> Result<Vec<String>, StoreError> {
        self.db
            .read(|c| {
                let mut st = c.prepare(
                    "SELECT prefix FROM tokens WHERE human = 1 AND revoked_at IS NULL ORDER BY id",
                )?;
                Ok(st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
            })
            .await
    }

    pub async fn get_token(&self, id: Id) -> Result<Option<TokenInfo>, StoreError> {
        self.db
            .read(move |c| {
                Ok(c.query_row(
                    &format!("SELECT {TOKEN_COLS} FROM tokens WHERE id = ?1"),
                    [id],
                    token_row,
                )
                .optional()?)
            })
            .await
    }

    pub async fn list_tokens(&self, user: Id) -> Result<Vec<TokenInfo>, StoreError> {
        self.db
            .read(move |c| {
                let mut st = c.prepare(&format!(
                    "SELECT {TOKEN_COLS} FROM tokens WHERE user_id = ?1 ORDER BY id"
                ))?;
                Ok(st.query_map([user], token_row)?.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Отзывает токен (повторный отзыв сохраняет первоначальное время); нет токена — `NotFound`.
    pub async fn revoke_token(&self, token: Id) -> Result<(), StoreError> {
        self.db
            .write(move |tx| {
                let n = tx.execute(
                    "UPDATE tokens SET revoked_at = COALESCE(revoked_at, ?2) WHERE id = ?1",
                    params![token, fmt_ts(crate::time::now())],
                )?;
                if n == 0 {
                    return Err(StoreError::NotFound);
                }
                Ok(())
            })
            .await
    }

    /// Проверяет токен по sha256. Без кэша: отзыв и блокировка действуют сразу.
    /// `last_used_at`/`last_ip` обновляются не чаще раза в 60 с на токен.
    pub async fn verify_token(
        &self,
        plaintext: &str,
        ip: Option<&str>,
    ) -> Result<Option<AuthToken>, StoreError> {
        let hash = hash_token(plaintext);
        let found = self
            .db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT t.id, t.user_id, t.access, t.revoked_at, t.last_used_at, u.disabled_at,
                            t.scope
                     FROM tokens t JOIN users u ON u.id = t.user_id
                     WHERE t.secret_hash = ?1",
                    [&hash],
                    |r| {
                        let auth = AuthToken {
                            token_id: r.get(0)?,
                            user_id: r.get(1)?,
                            access: r.get(2)?,
                            scope: TokenScope::from_column(r.get(6)?, 6)?.map(std::sync::Arc::new),
                        };
                        let revoked = r.get::<_, Option<String>>(3)?.is_some();
                        let last_used = ts_opt(r, 4).unwrap_or(None);
                        let disabled = r.get::<_, Option<String>>(5)?.is_some();
                        Ok((auth, revoked || disabled, last_used))
                    },
                )
                .optional()?)
            })
            .await?;
        let Some((auth, rejected, last_used)) = found else {
            return Ok(None);
        };
        if rejected {
            return Ok(None);
        }
        let now = crate::time::now();
        let stale =
            last_used.is_none_or(|t| now.as_second() - t.as_second() >= LAST_USED_THROTTLE_SECS);
        if stale {
            let ip = ip.map(str::to_string);
            let id = auth.token_id;
            let threshold = fmt_ts(
                now.checked_sub(Span::new().seconds(LAST_USED_THROTTLE_SECS))
                    .map_err(|e| StoreError::Corrupt(e.to_string()))?,
            );
            // Сбой обновления статистики не должен отклонять валидный токен.
            let _ = self
                .db
                .write(move |tx| {
                    tx.execute(
                        "UPDATE tokens SET last_used_at = ?2, last_ip = ?3
                         WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at < ?4)",
                        params![id, fmt_ts(now), ip, threshold],
                    )?;
                    Ok(())
                })
                .await;
        }
        Ok(Some(auth))
    }

    // ---- веб-сессии ----

    /// Создаёт сессию администратора: `(session_id для cookie, csrf)`. В БД id хранится как
    /// sha256.
    pub async fn create_web_session(
        &self,
        ip: Option<&str>,
    ) -> Result<(String, String), StoreError> {
        self.create_session(ip, None).await
    }

    /// Создаёт сессию пользователя `user` (§11.4): `(session_id для cookie, csrf)`.
    pub async fn create_user_session(
        &self,
        ip: Option<&str>,
        user: Id,
    ) -> Result<(String, String), StoreError> {
        self.create_session(ip, Some(user)).await
    }

    async fn create_session(
        &self,
        ip: Option<&str>,
        user: Option<Id>,
    ) -> Result<(String, String), StoreError> {
        let (id, csrf) = (random_b64(), random_b64());
        let (key, csrf_db) = (hash_token(&id), csrf.clone());
        let ip = ip.map(str::to_string);
        self.db
            .write(move |tx| {
                let now = crate::time::now();
                // простой меньше абсолютного предела: срок новой сессии — `now + SESSION_IDLE`
                let exp = now
                    .checked_add(SESSION_IDLE)
                    .map_err(|e| StoreError::Corrupt(e.to_string()))?;
                tx.execute(
                    "DELETE FROM web_sessions WHERE expires_at <= ?1",
                    [fmt_ts(now)],
                )?;
                tx.execute(
                    "INSERT INTO web_sessions (id, csrf_token, created_at, expires_at, ip, user_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![key, csrf_db, fmt_ts(now), fmt_ts(exp), ip, user],
                )?;
                Ok(())
            })
            .await?;
        Ok((id, csrf))
    }

    /// Живая сессия по открытому id; просроченная удаляется и не возвращается. Живой сдвигается
    /// срок (M8.10 §17.6б п. 2): `expires_at = min(now + SESSION_IDLE, created_at + SESSION_MAX)`
    /// не чаще раза в [`SESSION_RENEW_EVERY`] (правило — `renewed_expiry`). Сессии прежних
    /// выпусков (12 ч от входа) продлеваются им же с первого запроса: схема не менялась.
    pub async fn get_web_session(&self, id: &str) -> Result<Option<WebSession>, StoreError> {
        let key = hash_token(id);
        let k = key.clone();
        let row = self
            .db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT csrf_token, created_at, expires_at, ip, user_id FROM web_sessions
                     WHERE id = ?1",
                    [&k],
                    |r| {
                        Ok(WebSession {
                            user_id: r.get(4)?,
                            csrf_token: r.get(0)?,
                            created_at: ts_at(r, 1)?,
                            expires_at: ts_at(r, 2)?,
                            ip: r.get(3)?,
                        })
                    },
                )
                .optional()?)
            })
            .await?;
        let now = crate::time::now();
        match row {
            Some(mut ws) if ws.expires_at > now => {
                let Some(next) = renewed_expiry(ws.created_at, ws.expires_at, now) else {
                    return Ok(Some(ws));
                };
                let (at, to) = (fmt_ts(now), fmt_ts(next));
                // только живая строка и только вперёд: истёкшую не воскрешает, удалённую (выход,
                // смена пароля) не создаёт, срок не укорачивает (параллельный запрос)
                let renewed = self
                    .db
                    .write(move |tx| {
                        Ok(tx.execute(
                            "UPDATE web_sessions SET expires_at = ?2
                             WHERE id = ?1 AND expires_at > ?3 AND expires_at < ?2",
                            params![key, to, at],
                        )?)
                    })
                    .await;
                match renewed {
                    Ok(1) => ws.expires_at = next,
                    Ok(_) => {}
                    // сбой продления не отклоняет живую сессию: прежний срок ещё не прошёл
                    Err(e) if renew_warn_due(now) => {
                        tracing::warn!(error = %e, "продление веб-сессии не записано")
                    }
                    Err(e) => tracing::debug!(error = %e, "продление веб-сессии не записано"),
                }
                Ok(Some(ws))
            }
            Some(_) => {
                self.db
                    .write(move |tx| {
                        tx.execute("DELETE FROM web_sessions WHERE id = ?1", [&key])?;
                        Ok(())
                    })
                    .await?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    pub async fn delete_web_session(&self, id: &str) -> Result<(), StoreError> {
        let key = hash_token(id);
        self.db
            .write(move |tx| {
                tx.execute("DELETE FROM web_sessions WHERE id = ?1", [&key])?;
                Ok(())
            })
            .await
    }

    // ---- аудит ----

    /// Пишет запись аудита. `details` не должен содержать секретов.
    pub async fn audit(
        &self,
        actor: &str,
        user_id: Option<Id>,
        action: &str,
        target: Option<&str>,
        ip: Option<&str>,
        details: serde_json::Value,
    ) -> Result<(), StoreError> {
        let (actor, action) = (actor.to_string(), action.to_string());
        let (target, ip) = (target.map(str::to_string), ip.map(str::to_string));
        self.db
            .write(move |tx| {
                audit_tx(
                    tx,
                    &actor,
                    user_id,
                    &action,
                    target.as_deref(),
                    ip.as_deref(),
                    &details,
                )
            })
            .await
    }

    /// Записи аудита, новые первыми; `before_id` — курсор (строго меньше).
    pub async fn list_audit(
        &self,
        limit: u32,
        before_id: Option<i64>,
    ) -> Result<Vec<AuditRow>, StoreError> {
        self.list_audit_filtered(AuditFilter {
            limit,
            before: before_id,
            ..AuditFilter::default()
        })
        .await
    }

    /// Записи аудита по фильтру ([`AuditFilter`]), новые первыми (M7.4 §7.6 п. 1). Префикс
    /// действия сравнивается `substr`, а не `LIKE`: `_` в именах действий (`user_create`) — не
    /// шаблон. Время — строки фиксированной ширины ([`fmt_ts`]): порядок строк равен порядку
    /// времени, индекс `idx_audit_ts` работает.
    pub async fn list_audit_filtered(&self, f: AuditFilter) -> Result<Vec<AuditRow>, StoreError> {
        let (exact, prefix) = match f.action {
            Some(AuditAction::Exact(a)) => (Some(a), None),
            Some(AuditAction::Prefix(p)) => (None, Some(p)),
            None => (None, None),
        };
        let user = f.user.map(|u| u.to_string());
        let (since, until) = (f.since.map(fmt_ts), f.until.map(fmt_ts));
        self.db
            .read(move |c| {
                let mut st = c.prepare(
                    "SELECT id, ts, actor, user_id, action, target, ip, details FROM audit
                     WHERE (?1 IS NULL OR id < ?1)
                       AND (?3 IS NULL OR action = ?3)
                       AND (?4 IS NULL OR substr(action, 1, length(?4)) = ?4)
                       AND (?5 IS NULL OR user_id = ?5)
                       AND (?6 IS NULL OR ts >= ?6)
                       AND (?7 IS NULL OR ts < ?7)
                     ORDER BY id DESC LIMIT ?2",
                )?;
                let args = params![f.before, f.limit, exact, prefix, user, since, until];
                let rows = st.query_map(args, |r| {
                    let details: String = r.get(7)?;
                    Ok(AuditRow {
                        id: r.get(0)?,
                        ts: ts_at(r, 1)?,
                        actor: r.get(2)?,
                        user_id: r.get(3)?,
                        action: r.get(4)?,
                        target: r.get(5)?,
                        ip: r.get(6)?,
                        details: serde_json::from_str(&details).map_err(|e| conv_err(7, e))?,
                    })
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    // ---- исключённые из пересборки индекса базы ----

    /// Отмечает базу пользователя исключённой из пересборки индекса (повторная отметка
    /// обновляет ошибку и попытки). Переживает перезапуск: снимается [`Self::index_unskip`],
    /// когда база снова открылась и ей поставлен reindex.
    pub async fn index_skip(&self, user: Id, error: &str, attempts: u32) -> Result<(), StoreError> {
        let error: String = error.chars().take(1000).collect();
        self.db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO index_skipped (user_id, error, attempts, skipped_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(user_id) DO UPDATE SET error = excluded.error,
                         attempts = max(attempts, excluded.attempts),
                         skipped_at = excluded.skipped_at",
                    params![user, error, attempts, fmt_ts(crate::time::now())],
                )?;
                Ok(())
            })
            .await
    }

    /// Снимает отметку исключения базы.
    pub async fn index_unskip(&self, user: Id) -> Result<(), StoreError> {
        self.db
            .write(move |tx| {
                tx.execute("DELETE FROM index_skipped WHERE user_id = ?1", [user])?;
                Ok(())
            })
            .await
    }

    /// Исключённые из пересборки базы, по времени отметки.
    pub async fn index_skipped(&self) -> Result<Vec<SkippedIndex>, StoreError> {
        self.db
            .read(|c| {
                let mut st = c.prepare(
                    "SELECT user_id, error, attempts, skipped_at FROM index_skipped
                     ORDER BY skipped_at, user_id",
                )?;
                let rows = st.query_map([], |r| {
                    Ok(SkippedIndex {
                        user_id: r.get(0)?,
                        error: r.get(1)?,
                        attempts: r.get(2)?,
                        skipped_at: ts_at(r, 3)?,
                    })
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    // ---- настройки ----

    pub async fn get_setting<T: DeserializeOwned + Send + 'static>(
        &self,
        key: &str,
    ) -> Result<Option<T>, StoreError> {
        let key = key.to_string();
        let raw: Option<String> = self
            .db
            .read(move |c| {
                Ok(
                    c.query_row("SELECT value FROM settings WHERE key = ?1", [&key], |r| {
                        r.get(0)
                    })
                    .optional()?,
                )
            })
            .await?;
        raw.map(|s| serde_json::from_str(&s).map_err(json_err))
            .transpose()
    }

    /// Пачка строковых настроек со счётчиком версии — одной транзакцией (шаблоны блока
    /// инструкции, §15.5). `edits` — `(ключ, новое значение или None — сброс, значение по
    /// умолчанию)`: действующее значение — сохранённое, иначе по умолчанию. Ключ пишется, только
    /// если действующее значение меняется; тогда `version_key` становится
    /// `max(сохранённая, floor) + 1`. Возвращает новую версию и изменённые ключи (с признаком
    /// сброса) или `None`, если ничего не изменилось.
    pub async fn set_settings_versioned(
        &self,
        edits: Vec<(String, Option<String>, String)>,
        version_key: &str,
        floor: u32,
    ) -> Result<Option<(u32, Vec<(String, bool)>)>, StoreError> {
        let version_key = version_key.to_string();
        self.db
            .write(move |tx| {
                let get = |key: &str| -> Result<Option<String>, StoreError> {
                    Ok(tx
                        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                            r.get(0)
                        })
                        .optional()?)
                };
                let mut changed = Vec::new();
                for (key, new, default) in edits {
                    let stored: Option<String> = match get(&key)? {
                        Some(raw) => {
                            serde_json::from_str::<Option<String>>(&raw).map_err(json_err)?
                        }
                        None => None,
                    };
                    let old_eff = stored.as_deref().unwrap_or(&default);
                    let new_eff = new.as_deref().unwrap_or(&default);
                    if old_eff == new_eff {
                        continue;
                    }
                    let json = serde_json::to_string(&new).map_err(json_err)?;
                    tx.execute(
                        "INSERT INTO settings (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![key, json],
                    )?;
                    changed.push((key, new.is_none()));
                }
                if changed.is_empty() {
                    return Ok(None);
                }
                let saved = match get(&version_key)? {
                    Some(raw) => serde_json::from_str::<u32>(&raw).map_err(json_err)?,
                    None => 0,
                };
                let next = saved.max(floor).saturating_add(1);
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![version_key, next.to_string()],
                )?;
                Ok(Some((next, changed)))
            })
            .await
    }

    /// Правка общей настройки `key` по текущему значению одной транзакцией записи. `f` возвращает
    /// новое значение (`Some(null)` — удалить строку) или `None` — ничего не писать, и итог для
    /// вызывающего. Значение, равное сохранённому, не пишется.
    pub async fn update_setting<R: Send + 'static>(
        &self,
        key: &str,
        f: impl FnOnce(Option<serde_json::Value>) -> (Option<serde_json::Value>, R) + Send + 'static,
    ) -> Result<R, StoreError> {
        let key = key.to_string();
        self.db
            .write(move |tx| {
                let raw: Option<String> = tx
                    .query_row("SELECT value FROM settings WHERE key = ?1", [&key], |r| {
                        r.get(0)
                    })
                    .optional()?;
                let old = raw
                    .map(|s| serde_json::from_str(&s).map_err(json_err))
                    .transpose()?;
                let (value, out) = f(old.clone());
                match value {
                    None => {}
                    Some(v) if Some(&v) == old.as_ref() => {}
                    Some(v) if v.is_null() => {
                        tx.execute("DELETE FROM settings WHERE key = ?1", [&key])?;
                    }
                    Some(v) => {
                        let json = serde_json::to_string(&v).map_err(json_err)?;
                        tx.execute(
                            "INSERT INTO settings (key, value) VALUES (?1, ?2)
                             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                            params![key, json],
                        )?;
                    }
                }
                Ok(out)
            })
            .await
    }

    /// Переносит одноимённые личные настройки всех пользователей в общую строку `settings` под
    /// одноразовой отметкой `mark`. Побеждает наибольший числовой `rev`, при равенстве — наименьший
    /// `user_id`, поэтому исход не зависит от первого обратившегося. Старые строки удаляются;
    /// если их нет, общая строка не создаётся, а отметка всё равно ставится.
    pub async fn consolidate_user_setting(
        &self,
        mark: &str,
        key: &str,
    ) -> Result<Option<usize>, StoreError> {
        let (mark, key) = (mark.to_string(), key.to_string());
        self.db
            .write(move |tx| {
                let done: Option<i64> = tx
                    .query_row("SELECT 1 FROM settings WHERE key = ?1", [&mark], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if done.is_some() {
                    return Ok(None);
                }
                let raw: Vec<(Id, String)> = {
                    let mut st = tx.prepare(
                        "SELECT user_id, value FROM user_settings WHERE key = ?1 ORDER BY user_id",
                    )?;
                    st.query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<Result<_, _>>()?
                };
                let mut selected: Option<(Id, u64, serde_json::Value)> = None;
                for (user, raw) in &raw {
                    let value: serde_json::Value = serde_json::from_str(raw).map_err(json_err)?;
                    let rev = value
                        .get("rev")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    if selected.as_ref().is_none_or(|(id, old_rev, _)| {
                        rev > *old_rev || (rev == *old_rev && user < id)
                    }) {
                        selected = Some((*user, rev, value));
                    }
                }
                if let Some((_, _, value)) = selected {
                    let json = serde_json::to_string(&value).map_err(json_err)?;
                    tx.execute(
                        "INSERT INTO settings (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![key, json],
                    )?;
                }
                let n = tx.execute("DELETE FROM user_settings WHERE key = ?1", [&key])?;
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, 'true')",
                    [&mark],
                )?;
                Ok(Some(n))
            })
            .await
    }

    // ---- настройки пользователя (`user_settings`) ----

    /// Сохранённые настройки пользователя: `(ключ, JSON)` по ключу. Отсутствующий ключ —
    /// значение по умолчанию, его знает вызывающий.
    pub async fn user_settings(
        &self,
        user: Id,
    ) -> Result<Vec<(String, serde_json::Value)>, StoreError> {
        let rows: Vec<(String, String)> = self
            .db
            .read(move |c| {
                let mut st = c.prepare(
                    "SELECT key, value FROM user_settings WHERE user_id = ?1 ORDER BY key",
                )?;
                Ok(st
                    .query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?)
            })
            .await?;
        rows.into_iter()
            .map(|(k, v)| Ok((k, serde_json::from_str(&v).map_err(json_err)?)))
            .collect()
    }

    /// Пишет настройки пользователя одной транзакцией; нет пользователя — `NotFound`.
    /// Возвращает прежние значения изменённых ключей (`None` — не было строки); ключ, значение
    /// которого не меняется, не пишется и не возвращается. Значение `null` удаляет строку ключа
    /// (вызывающий снова берёт умолчание); строки не было — ничего не меняется.
    pub async fn set_user_settings(
        &self,
        user: Id,
        edits: Vec<(String, serde_json::Value)>,
    ) -> Result<Vec<(String, Option<serde_json::Value>)>, StoreError> {
        self.db
            .write(move |tx| {
                let exists: Option<i64> = tx
                    .query_row("SELECT 1 FROM users WHERE id = ?1", [user], |r| r.get(0))
                    .optional()?;
                if exists.is_none() {
                    return Err(StoreError::NotFound);
                }
                let mut changed = Vec::new();
                for (key, value) in edits {
                    let old: Option<String> = tx
                        .query_row(
                            "SELECT value FROM user_settings WHERE user_id = ?1 AND key = ?2",
                            params![user, key],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let old = old
                        .map(|s| serde_json::from_str::<serde_json::Value>(&s).map_err(json_err))
                        .transpose()?;
                    if old.as_ref() == Some(&value) {
                        continue;
                    }
                    // `null` — снять сохранённое значение: ключ снова идёт за умолчанием
                    if value.is_null() {
                        if old.is_some() {
                            tx.execute(
                                "DELETE FROM user_settings WHERE user_id = ?1 AND key = ?2",
                                params![user, key],
                            )?;
                            changed.push((key, old));
                        }
                        continue;
                    }
                    let json = serde_json::to_string(&value).map_err(json_err)?;
                    tx.execute(
                        "INSERT INTO user_settings (user_id, key, value) VALUES (?1, ?2, ?3)
                         ON CONFLICT(user_id, key) DO UPDATE SET value = excluded.value",
                        params![user, key, json],
                    )?;
                    changed.push((key, old));
                }
                Ok(changed)
            })
            .await
    }

    /// Правка настройки `key` пользователя по его текущим строкам одной транзакцией записи
    /// (M8.10, паузы исполнителя по подключениям): `f` получает все строки пользователя (как
    /// [`Self::user_settings`], в той же транзакции) и возвращает новое значение ключа
    /// (`Some(null)` — удалить строку) или `None` — ничего не писать, и итог для вызывающего.
    /// Значение, равное сохранённому, не пишется. Нет пользователя — `NotFound`.
    pub async fn update_user_setting<R: Send + 'static>(
        &self,
        user: Id,
        key: &str,
        f: impl FnOnce(&[(String, serde_json::Value)]) -> (Option<serde_json::Value>, R)
        + Send
        + 'static,
    ) -> Result<R, StoreError> {
        let key = key.to_string();
        self.db
            .write(move |tx| {
                let exists: Option<i64> = tx
                    .query_row("SELECT 1 FROM users WHERE id = ?1", [user], |r| r.get(0))
                    .optional()?;
                if exists.is_none() {
                    return Err(StoreError::NotFound);
                }
                let raw: Vec<(String, String)> = {
                    let mut st = tx.prepare(
                        "SELECT key, value FROM user_settings WHERE user_id = ?1 ORDER BY key",
                    )?;
                    st.query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<Result<_, _>>()?
                };
                let rows = raw
                    .into_iter()
                    .map(|(k, v)| Ok((k, serde_json::from_str(&v).map_err(json_err)?)))
                    .collect::<Result<Vec<(String, serde_json::Value)>, StoreError>>()?;
                let old = rows.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
                let (value, out) = f(&rows);
                match value {
                    None => {}
                    Some(v) if Some(&v) == old.as_ref() => {}
                    Some(v) if v.is_null() => {
                        tx.execute(
                            "DELETE FROM user_settings WHERE user_id = ?1 AND key = ?2",
                            params![user, key],
                        )?;
                    }
                    Some(v) => {
                        let json = serde_json::to_string(&v).map_err(json_err)?;
                        tx.execute(
                            "INSERT INTO user_settings (user_id, key, value) VALUES (?1, ?2, ?3)
                             ON CONFLICT(user_id, key) DO UPDATE SET value = excluded.value",
                            params![user, key, json],
                        )?;
                    }
                }
                Ok(out)
            })
            .await
    }

    /// Настройка `key` с проверкой прежнего значения одной транзакцией (M7.6, настройки сервера
    /// внутренних работ): пишет `value` (`None` — удаляет строку), только если сохранённое
    /// сейчас — `expected` (`None` — строки нет); иначе ничего не пишет и возвращает `false`:
    /// правка поверх чужой, вызывающий отвечает 409.
    pub async fn swap_setting(
        &self,
        key: &str,
        expected: Option<serde_json::Value>,
        value: Option<serde_json::Value>,
    ) -> Result<bool, StoreError> {
        let key = key.to_string();
        let json = value
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(json_err)?;
        self.db
            .write(move |tx| {
                let raw: Option<String> = tx
                    .query_row("SELECT value FROM settings WHERE key = ?1", [&key], |r| {
                        r.get(0)
                    })
                    .optional()?;
                let stored = raw
                    .map(|s| serde_json::from_str::<serde_json::Value>(&s).map_err(json_err))
                    .transpose()?;
                if stored != expected {
                    return Ok(false);
                }
                match json {
                    Some(j) => tx.execute(
                        "INSERT INTO settings (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![key, j],
                    )?,
                    None => tx.execute("DELETE FROM settings WHERE key = ?1", [&key])?,
                };
                Ok(true)
            })
            .await
    }

    /// Одноразовый шаг данных под отметкой `mark` в `settings` (M8.10 §17.5, не миграция схемы:
    /// версия `system.db` не растёт, ручной откат выпуска возможен): удаляет строки
    /// `user_settings` с ключом `key` и значением `value` (JSON) и ставит отметку — одной
    /// транзакцией. Отметка уже есть — ничего не делает и возвращает `None`; иначе — число
    /// удалённых строк.
    pub async fn once_delete_user_settings(
        &self,
        mark: &str,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Option<usize>, StoreError> {
        let (mark, key) = (mark.to_string(), key.to_string());
        let json = serde_json::to_string(value).map_err(json_err)?;
        self.db
            .write(move |tx| {
                let done: Option<i64> = tx
                    .query_row("SELECT 1 FROM settings WHERE key = ?1", [&mark], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if done.is_some() {
                    return Ok(None);
                }
                let n = tx.execute(
                    "DELETE FROM user_settings WHERE key = ?1 AND value = ?2",
                    params![key, json],
                )?;
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, 'true')",
                    [&mark],
                )?;
                Ok(Some(n))
            })
            .await
    }

    pub async fn set_setting<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
    ) -> Result<(), StoreError> {
        let key = key.to_string();
        let json = serde_json::to_string(value).map_err(json_err)?;
        self.db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, json],
                )?;
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сбой записи продления предупреждает не чаще раза в `SESSION_RENEW_EVERY` (рецензия T13б,
    /// Minor 6): первая — `warn`, до 10 мин после неё — нет, ровно через 10 мин — снова.
    #[test]
    fn renew_warning_throttled() {
        let t0: Timestamp = "2026-12-06T12:00:00Z".parse().unwrap();
        let sec = SignedDuration::from_secs(1);
        assert!(renew_warn_due(t0));
        assert!(!renew_warn_due(t0));
        assert!(!renew_warn_due(t0 + SESSION_RENEW_EVERY - sec));
        assert!(renew_warn_due(t0 + SESSION_RENEW_EVERY));
        assert!(!renew_warn_due(t0 + SESSION_RENEW_EVERY + sec));
    }
}
