//! Ошибки API в формате RFC 9457 (`application/problem+json`).
use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use zam_core::SolutionGuid;
use zam_store::StoreError;

/// Тип problem «символа нет в карте кода» (M5.6 §9): MCP `memory_code` отличает его от прочих 404.
pub const CODE_SYMBOL_NOT_FOUND: &str = "/problems/code-symbol-not-found";

/// Тип problem отказа CSRF (M8.10 §17.6б п. 1): WebUI отличает его от нехватки прав
/// (`about:blank`).
pub const CSRF_PROBLEM: &str = "/problems/csrf";
/// `title` и `detail` отказа CSRF (M8.10 §17.6б п. 1, дословно).
pub const CSRF_TITLE: &str = "Страница устарела: вход в этом браузере сменился — обновите страницу";

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("требуется аутентификация")]
    Unauthorized,
    #[error("доступ запрещён")]
    Forbidden,
    /// 403 с пояснением (например, запись участником с режимом `ro`).
    #[error("{0}")]
    Denied(String),
    /// 403 [`CSRF_PROBLEM`] (M8.10 §17.6б п. 1): изменяющий запрос по cookie-сессии без
    /// `X-CSRF-Token` или с чужим — вход в браузере сменился (повторный вход в другой вкладке).
    /// Проверка идёт до обработчика: запрос ничего не изменил, его можно повторить с токеном из
    /// `GET /auth/me`. Ожидаемый токен в ответ не попадает.
    #[error("{}", CSRF_TITLE)]
    Csrf,
    /// 403 `/problems/password-change-required` (§11.4): пользователь входит с паролем,
    /// заданным администратором, и обязан сменить его (`POST /auth/password`).
    #[error("смените пароль, заданный администратором: POST /auth/password")]
    PasswordChangeRequired,
    /// Нет доступа к общему решению (§11.6): запрос ждёт, отклонён или отозван.
    #[error("нет доступа к решению {guid}: {}", access_state_text(state))]
    SolutionAccess {
        guid: SolutionGuid,
        /// `pending` | `rejected` | `revoked`.
        state: &'static str,
    },
    /// 403 `/problems/token-scope` (M8.2 §1.2): ограниченная область токена не даёт доступа к
    /// проекту (`guid` — его GUID, в теле — `agent_solution_id`), к глобальной области Knowledge
    /// или к подключению новых проектов. `detail` называет, какой токен нужен.
    #[error("{detail}")]
    TokenScope {
        detail: String,
        guid: Option<SolutionGuid>,
    },
    /// 409 `/problems/team-disabled`: администратор ещё не включил общую память команды.
    #[error(
        "общая память команды выключена — её включает администратор (WebUI, «Администрирование» → «Команда»)"
    )]
    TeamDisabled,
    /// 403 `/problems/team-role`: роль не даёт предлагать записи команде.
    #[error(
        "ваша роль в команде — «{0}»: предлагать в общее может роль «предлагает» (её выдаёт администратор)"
    )]
    TeamRole(&'static str),
    /// 403 `/problems/team-write`: агент предлагает запись, но не пишет в базу команды напрямую.
    #[error(
        "в знания команды агент не пишет: предложите — memory_update_entry {{id, action: \"share\", reason}} (CLI — zam team share); решает человек"
    )]
    TeamWrite,
    /// 422 `/problems/team-private`: явная пометка «личное» запрещает перенос.
    #[error("помечено «личное» — в общее не переносится; снимите пометку, если это ошибка")]
    TeamPrivate,
    /// 409 `/problems/team-reviews-full`: очередь модератора достигла 200 рассмотрений.
    #[error("у модератора уже 200 предложений — дождитесь его решения")]
    TeamReviewsFull,
    /// 413 `code: share_too_large`: вложения заметки превышают общий предел переноса.
    #[error("вложения заметки больше предела переноса {limit} байт")]
    TeamShareTooLarge { limit: u64 },
    #[error("ресурс не найден")]
    NotFound,
    /// 400 `/problems/session-required` (M6 §8а): запись снимка сессии без явной сессии —
    /// `X-Zam-Session` не совпадает с `{id}` пути.
    #[error("{0}")]
    SessionRequired(String),
    /// 404 `/problems/session-not-found` (M6 §8а): сессии нет в базе пользователя запроса — в
    /// отличие от 404 старого сервера без маршрута (`about:blank`).
    #[error("сессия не найдена: зарегистрируйте её (POST /sessions)")]
    SessionNotFound,
    /// 404 `/problems/import-expired` (M8.6 §4): анализ импорта документов неизвестен, истёк, уже
    /// записан или принадлежит другому пользователю или пространству.
    #[error("анализ устарел — добавьте файлы снова")]
    ImportExpired,
    /// 404 [`CODE_SYMBOL_NOT_FOUND`] (M5.6 §9): символа нет в карте решения — в отличие от
    /// выключенной карты и неизвестного решения (`about:blank`).
    #[error("{0}")]
    CodeSymbolNotFound(String),
    /// `extra` — расширения RFC 9457: поля попадают в тело problem рядом с `detail`.
    #[error("{detail}")]
    Conflict {
        detail: String,
        extra: Map<String, Value>,
    },
    /// 409 `/problems/possible-duplicate` (§7.5): похожий insight уже есть; `extra` —
    /// `candidates` и `dedup`.
    #[error("{detail}")]
    PossibleDuplicate {
        detail: String,
        extra: Map<String, Value>,
    },
    /// 409 `/problems/term-conflict` (M4.5 §2.1): имя или псевдоним термина занят действующим
    /// термином пространства; тело несёт `conflicts: [{id, title, matched}]`.
    #[error("имя или псевдоним термина уже занят: {}", term_conflict_names(.0))]
    TermConflict(Vec<zam_store::TermConflict>),
    /// 409 `/problems/task-claimed` (M4.5 §3): задача захвачена другой сессией; тело несёт
    /// `claimed_by {session, agent, until}`.
    #[error("задача уже захвачена другой сессией")]
    TaskClaimed(zam_store::Claim),
    /// 409 `/problems/already-answered` (M4.5 §4): вопрос уже отвечен; тело несёт `decision_id`
    /// решения из первого ответа.
    #[error("вопрос уже отвечен")]
    AlreadyAnswered { decision_id: Option<zam_core::Id> },
    /// 409 `/problems/report-immutable` (M5.5 §4): отчёт не меняется после записи —
    /// исправление пишется новым отчётом.
    #[error("отчёт неизменяем — напишите новый")]
    ReportImmutable,
    /// 422 `/problems/reason-required` (M4.5 §3): переоткрытие задачи без причины.
    #[error("{0}")]
    ReasonRequired(String),
    /// 400 `/problems/by-required` (M4.5 §4, финальное ревью I-2): ответ на вопрос токеном
    /// без явного `by` — чей это ответ, решает агент, а не умолчание.
    #[error("укажите by: human — ответ человека, by: agent — решение агента")]
    ByRequired,
    /// 403 `/problems/idea-human-decision` (M5.7 §5): решение по идее за человека агентом.
    #[error("решение по идее принимает человек: передайте его слова с by: human")]
    IdeaHumanDecision,
    /// 403 `/problems/idea-human-owned` (M5.7 §7.1): токен правит или удаляет идею человека.
    #[error("идею человека правит человек; дополнение — append")]
    IdeaHumanOwned,
    /// 409 `/problems/idea-agent-origin` (M5.7 §5): идея «от агента» не предлагается и не
    /// начинается, пока человек не примет её как свою.
    #[error("идея от агента: сначала человек принимает идею как свою")]
    IdeaAgentOrigin,
    /// 409 `/problems/idea-mode` (M6.5 §7): операция не того режима идей `ideas.mode` владельца
    /// базы — разбор в режиме `propose` или `propose` идеи `new` в режиме `review`; в `detail` —
    /// что делать вместо неё.
    #[error("{0}")]
    IdeaMode(String),
    /// 409 `/problems/already-decided` (M5.7 §5): «начать» уже было; тело несёт `task_id`.
    #[error("по идее уже решено «начать»: задача создана (task_id)")]
    AlreadyDecided { task_id: Option<zam_core::Id> },
    /// 409 `/problems/already-adopted` (M5.7 §5.4): идея уже человека.
    #[error("идея уже принята как своя")]
    AlreadyAdopted,
    /// 409 `/problems/works-disabled` (M7.3 §6.1, решение координатора 76): `[works] enabled =
    /// false` — ручные запуски внутренних работ и проверки памяти, проверка подключения модели.
    #[error("{0}")]
    WorksDisabled(String),
    /// 409 `/problems/work-not-claimed` (M7.3 §6.3 п. 4): итог или возврат работы не от сессии,
    /// захватившей её (`running`), — работа снята, истекла, закрыта или захвачена другой сессией.
    #[error("{0}")]
    WorkNotClaimed(String),
    /// 409 `/problems/proposals-full` (M7.3 §6.7 п. 2): открытых кандидатов в Rules у
    /// пользователя — предел (`zam_store::proposals::PROPOSALS_OPEN_MAX`).
    #[error("{0}")]
    ProposalsFull(String),
    /// 409 `/problems/backup-running` (M7 §5.6): копия в процессе сервера уже идёт — со страницы
    /// «Копии» или по расписанию (один замок); тело несёт `running {started_at, by}`.
    #[error("копия уже идёт ({}): дождитесь её конца", backup_by_text(.0.by))]
    BackupRunning(crate::backup::runner::Running),
    /// 409 `/problems/purge-running` (M8.2 §2.4): очистка истории уже идёт; тело несёт `running
    /// {started_at, request, done}`.
    #[error("очистка истории уже идёт: дождитесь её конца")]
    PurgeRunning(Value),
    /// 409 `/problems/update-running` (M8.9 §5.4): задача обновления сервера идёт (`status.json`
    /// не в итоговом состоянии); тело несёт `job` — её `status.json`, `detail` — что идёт и когда
    /// задачу сочтут зависшей (`update::job::running_detail`).
    #[error("{detail}")]
    UpdateRunning { job: Value, detail: String },
    /// 409 `/problems/update-unavailable` (M8.9 §5.1, §5.4): режим запуска без кнопки
    /// обновления; в `detail` — причина и что сделать.
    #[error("{reason}")]
    UpdateUnavailable { reason: String },
    /// 409 `/problems/update-check-disabled` (M8.9 §4): «Проверить сейчас» при `[update] check =
    /// false`.
    #[error("{0}")]
    UpdateCheckDisabled(String),
    /// 409 `/problems/check-running` (M7.3 §6.5 п. 1): у пользователя уже идёт прогон проверки
    /// памяти; тело несёт `run` — идущий прогон.
    #[error("прогон проверки памяти уже идёт — дождитесь его конца")]
    CheckRunning { run: zam_core::Id },
    /// 409 `/problems/check-accept-not-latest` (M7.3 §6.5 п. 5): принять как норму можно только
    /// последний ночной прогон идущего эпизода регрессии.
    #[error("принять как норму можно только последний ночной прогон идущего эпизода регрессии")]
    CheckAcceptNotLatest,
    /// 409 `/problems/probe-duplicate` (M7.4 §7.6 п. 3): ручная проба повторяет вопрос активной
    /// пробы пространства (нормализованная строка).
    #[error("{0}")]
    ProbeDuplicate(String),
    /// 409 `/problems/probes-limit` (M7.4 §7.6 п. 3): активных проб с целью —
    /// `zam_store::probes::PROBES_MAX`.
    #[error("{0}")]
    ProbesLimit(String),
    /// 422 `/problems/option-required` (M5.7 §5.3): ответ на вопрос-предложение без варианта.
    #[error("{0}")]
    OptionRequired(String),
    #[error("{0}")]
    PayloadTooLarge(String),
    /// 428 `/problems/precondition-required` (§11.3): правка без `If-Match`; в `detail` —
    /// что передать.
    #[error("{0}")]
    PreconditionRequired(String),
    #[error("{0}")]
    Unprocessable(String),
    /// 422 с машинным `code` и дополнительными полями.
    #[error("{detail}")]
    UnprocessableWith {
        detail: String,
        extra: serde_json::Map<String, Value>,
    },
    /// 422 `/problems/locator-invalid` (M5 §4): `locator` в `/read` неверного формата или у цели
    /// без документа (заметка, запись журнала).
    #[error("{0}")]
    LocatorInvalid(String),
    /// 422 источника выжимки кэша (§9.4): `kind` — тип problem `/problems/cache-cross-db`,
    /// `/problems/cache-forbidden-source` или `/problems/cache-source-not-found`.
    #[error("{detail}")]
    CacheSource { kind: &'static str, detail: String },
    /// 422 `/problems/idempotency-mismatch`: ключ повторён с другим запросом.
    #[error("{0}")]
    IdempotencyMismatch(String),
    /// 422 `/problems/secret-context-changed`, `code: secret_context_changed` (M7 §4.3.2, круг
    /// правок 1 задачи 6 M7.1): правка агента по маске выводит восстановленный секрет из-под
    /// маски; в `detail` — номера строк маскированного вида, без значений.
    #[error("{0}")]
    SecretContextChanged(String),
    /// 422 `/problems/secrets-detected`, `code: secrets_detected` (M7.5 §8.9 п. 5): запись с
    /// `reject_secrets: true`, в тексте которой сканер нашёл новые значения, похожие на секреты, —
    /// ничего не записано; тело несёт `secrets_detected: [{kind, line}]` (без значений).
    #[error("{detail}")]
    SecretsDetected { detail: String, hits: Vec<Value> },
    /// 422 `/problems/certainty` (§7.5): нарушение матрицы прав `certainty` — нет
    /// доказательства или причины; `code` — машинный код ([`zam_store::CertaintyError::code`]).
    #[error("{0}")]
    Certainty(zam_store::CertaintyError),
    #[error("слишком много запросов")]
    RateLimited { retry_after_s: u64 },
    /// 429 `/problems/rate-limited` с `Retry-After`, пояснением в `detail` и машинным кодом
    /// причины `code` в теле, если он задан (M8.9 §5.4: «Проверить сейчас» чаще раза в 60 с или
    /// во время идущей проверки).
    #[error("{detail}")]
    TooManyRequests {
        detail: String,
        retry_after_s: u64,
        code: Option<&'static str>,
    },
    /// 503 `/problems/busy` с `Retry-After`: заняты разрешения на большие тела запросов
    /// ([`crate::api::big_body`]).
    #[error("сервер занят обработкой больших запросов — повторите позже")]
    Busy { retry_after_s: u64 },
    /// 503 `/problems/busy` с `Retry-After`: заняты слоты экспорта пространства
    /// ([`crate::api::transfer::export`], M6 §12б.5).
    #[error("уже идут другие экспорты пространств — повторите позже")]
    ExportBusy { retry_after_s: u64 },
    /// 503 `/problems/busy` с `Retry-After`: занят слот сборки PDF заметки
    /// ([`crate::api::nodes::export`], M8.6).
    #[error("уже собирается другой PDF — повторите позже")]
    PdfBusy { retry_after_s: u64 },
    /// 503 `/problems/busy` с `Retry-After`: сервер останавливается (экспорт не начинается).
    #[error("сервер останавливается — повторите позже")]
    ShuttingDown { retry_after_s: u64 },
    #[error("{0}")]
    Unavailable(String),
    /// 507 `/problems/insufficient-storage`: на диске сервера мало места для приёма (импорт
    /// пространства, M6 §12б.5).
    #[error("{0}")]
    InsufficientStorage(String),
    /// 408 `/problems/timeout`: тело запроса не получено в срок ([`crate::api::big_body`]).
    #[error("{0}")]
    RequestTimeout(String),
    /// 503 `/problems/vault-locked` (§7.6): мастер-ключ не подходит или файла ключа нет при
    /// существующих ключах; в `detail` — причина (без путей и ключей).
    #[error("Vault заблокирован: {0}")]
    VaultLocked(String),
    /// Подробности только в лог; клиенту уходит общий текст.
    #[error("внутренняя ошибка")]
    Internal(String),
}

impl ApiError {
    /// 500 для прерванной задачи `spawn_blocking`: в журнал — только вид сбоя. Текст паники
    /// (`JoinError` через `Display`) не выводится: при панике на срезе строки в нём бывает
    /// до 256 символов незамаскированного исходника заметки.
    pub fn aborted(what: &str, e: &tokio::task::JoinError) -> ApiError {
        ApiError::Internal(format!(
            "{what} прерван (panic = {}, cancelled = {})",
            e.is_panic(),
            e.is_cancelled()
        ))
    }

    /// Конфликт без расширений.
    pub fn conflict(detail: impl Into<String>) -> ApiError {
        ApiError::Conflict {
            detail: detail.into(),
            extra: Map::new(),
        }
    }

    /// Конфликт с машинным кодом `code` и расширениями `extra` (поля тела problem рядом с
    /// `detail`): один помощник для маршрутов внутренних работ (финальное ревью M7.3, Minor 6).
    pub fn conflict_code(
        code: &str,
        detail: impl Into<String>,
        extra: &[(&str, Value)],
    ) -> ApiError {
        let mut m = Map::new();
        m.insert("code".into(), json!(code));
        for (k, v) in extra {
            m.insert((*k).to_string(), v.clone());
        }
        ApiError::Conflict {
            detail: detail.into(),
            extra: m,
        }
    }

    /// Статус ответа problem.
    pub fn status(&self) -> StatusCode {
        self.parts().0
    }

    fn parts(&self) -> (StatusCode, &'static str, &'static str) {
        match self {
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "about:blank", "Bad Request"),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "about:blank", "Unauthorized"),
            ApiError::Forbidden | ApiError::Denied(_) => {
                (StatusCode::FORBIDDEN, "about:blank", "Forbidden")
            }
            // `title` — текст для человека, как его задаёт §17.6б п. 1 (у прочих — фраза статуса)
            ApiError::Csrf => (StatusCode::FORBIDDEN, CSRF_PROBLEM, CSRF_TITLE),
            ApiError::PasswordChangeRequired => (
                StatusCode::FORBIDDEN,
                "/problems/password-change-required",
                "Forbidden",
            ),
            ApiError::SolutionAccess { .. } => (
                StatusCode::FORBIDDEN,
                "/problems/solution-access",
                "Forbidden",
            ),
            ApiError::TokenScope { .. } => {
                (StatusCode::FORBIDDEN, "/problems/token-scope", "Forbidden")
            }
            ApiError::TeamDisabled => (StatusCode::CONFLICT, "/problems/team-disabled", "Conflict"),
            ApiError::TeamRole(_) => (StatusCode::FORBIDDEN, "/problems/team-role", "Forbidden"),
            ApiError::TeamWrite => (StatusCode::FORBIDDEN, "/problems/team-write", "Forbidden"),
            ApiError::TeamPrivate => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/team-private",
                "Unprocessable Entity",
            ),
            ApiError::TeamReviewsFull => (
                StatusCode::CONFLICT,
                "/problems/team-reviews-full",
                "Conflict",
            ),
            ApiError::TeamShareTooLarge { .. } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "/problems/too-large",
                "Payload Too Large",
            ),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "about:blank", "Not Found"),
            ApiError::SessionRequired(_) => (
                StatusCode::BAD_REQUEST,
                "/problems/session-required",
                "Bad Request",
            ),
            ApiError::ImportExpired => (
                StatusCode::NOT_FOUND,
                "/problems/import-expired",
                "Not Found",
            ),
            ApiError::SessionNotFound => (
                StatusCode::NOT_FOUND,
                "/problems/session-not-found",
                "Not Found",
            ),
            ApiError::Conflict { .. } => (StatusCode::CONFLICT, "/problems/conflict", "Conflict"),
            ApiError::PossibleDuplicate { .. } => (
                StatusCode::CONFLICT,
                "/problems/possible-duplicate",
                "Conflict",
            ),
            ApiError::TermConflict(_) => {
                (StatusCode::CONFLICT, "/problems/term-conflict", "Conflict")
            }
            ApiError::TaskClaimed(_) => {
                (StatusCode::CONFLICT, "/problems/task-claimed", "Conflict")
            }
            ApiError::AlreadyAnswered { .. } => (
                StatusCode::CONFLICT,
                "/problems/already-answered",
                "Conflict",
            ),
            ApiError::ReportImmutable => (
                StatusCode::CONFLICT,
                "/problems/report-immutable",
                "Conflict",
            ),
            ApiError::ReasonRequired(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/reason-required",
                "Unprocessable Content",
            ),
            ApiError::ByRequired => (
                StatusCode::BAD_REQUEST,
                "/problems/by-required",
                "Bad Request",
            ),
            ApiError::IdeaHumanDecision => (
                StatusCode::FORBIDDEN,
                "/problems/idea-human-decision",
                "Forbidden",
            ),
            ApiError::IdeaHumanOwned => (
                StatusCode::FORBIDDEN,
                "/problems/idea-human-owned",
                "Forbidden",
            ),
            ApiError::IdeaAgentOrigin => (
                StatusCode::CONFLICT,
                "/problems/idea-agent-origin",
                "Conflict",
            ),
            ApiError::IdeaMode(_) => (StatusCode::CONFLICT, "/problems/idea-mode", "Conflict"),
            ApiError::AlreadyDecided { .. } => (
                StatusCode::CONFLICT,
                "/problems/already-decided",
                "Conflict",
            ),
            ApiError::AlreadyAdopted => (
                StatusCode::CONFLICT,
                "/problems/already-adopted",
                "Conflict",
            ),
            ApiError::WorksDisabled(_) => {
                (StatusCode::CONFLICT, "/problems/works-disabled", "Conflict")
            }
            ApiError::WorkNotClaimed(_) => (
                StatusCode::CONFLICT,
                "/problems/work-not-claimed",
                "Conflict",
            ),
            ApiError::ProposalsFull(_) => {
                (StatusCode::CONFLICT, "/problems/proposals-full", "Conflict")
            }
            ApiError::BackupRunning(_) => {
                (StatusCode::CONFLICT, "/problems/backup-running", "Conflict")
            }
            ApiError::PurgeRunning(_) => {
                (StatusCode::CONFLICT, "/problems/purge-running", "Conflict")
            }
            ApiError::UpdateRunning { .. } => {
                (StatusCode::CONFLICT, "/problems/update-running", "Conflict")
            }
            ApiError::UpdateUnavailable { .. } => (
                StatusCode::CONFLICT,
                "/problems/update-unavailable",
                "Conflict",
            ),
            ApiError::UpdateCheckDisabled(_) => (
                StatusCode::CONFLICT,
                "/problems/update-check-disabled",
                "Conflict",
            ),
            ApiError::CheckRunning { .. } => {
                (StatusCode::CONFLICT, "/problems/check-running", "Conflict")
            }
            ApiError::CheckAcceptNotLatest => (
                StatusCode::CONFLICT,
                "/problems/check-accept-not-latest",
                "Conflict",
            ),
            ApiError::ProbeDuplicate(_) => (
                StatusCode::CONFLICT,
                "/problems/probe-duplicate",
                "Conflict",
            ),
            ApiError::ProbesLimit(_) => {
                (StatusCode::CONFLICT, "/problems/probes-limit", "Conflict")
            }
            ApiError::OptionRequired(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/option-required",
                "Unprocessable Content",
            ),
            ApiError::PayloadTooLarge(_) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "/problems/too-large",
                "Payload Too Large",
            ),
            ApiError::PreconditionRequired(_) => (
                StatusCode::PRECONDITION_REQUIRED,
                "/problems/precondition-required",
                "Precondition Required",
            ),
            ApiError::Unprocessable(_) | ApiError::UnprocessableWith { .. } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/unprocessable",
                "Unprocessable Content",
            ),
            ApiError::CodeSymbolNotFound(_) => {
                (StatusCode::NOT_FOUND, CODE_SYMBOL_NOT_FOUND, "Not Found")
            }
            ApiError::LocatorInvalid(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/locator-invalid",
                "Unprocessable Content",
            ),
            ApiError::CacheSource { kind, .. } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                kind,
                "Unprocessable Content",
            ),
            ApiError::IdempotencyMismatch(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/idempotency-mismatch",
                "Unprocessable Content",
            ),
            ApiError::SecretContextChanged(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/secret-context-changed",
                "Unprocessable Content",
            ),
            ApiError::SecretsDetected { .. } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/secrets-detected",
                "Unprocessable Content",
            ),
            ApiError::Certainty(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "/problems/certainty",
                "Unprocessable Content",
            ),
            ApiError::RateLimited { .. } | ApiError::TooManyRequests { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                "/problems/rate-limited",
                "Too Many Requests",
            ),
            ApiError::Busy { .. }
            | ApiError::ExportBusy { .. }
            | ApiError::PdfBusy { .. }
            | ApiError::ShuttingDown { .. } => (
                StatusCode::SERVICE_UNAVAILABLE,
                "/problems/busy",
                "Service Unavailable",
            ),
            ApiError::RequestTimeout(_) => (
                StatusCode::REQUEST_TIMEOUT,
                "/problems/timeout",
                "Request Timeout",
            ),
            ApiError::Unavailable(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "about:blank",
                "Service Unavailable",
            ),
            ApiError::InsufficientStorage(_) => (
                StatusCode::INSUFFICIENT_STORAGE,
                "/problems/insufficient-storage",
                "Insufficient Storage",
            ),
            ApiError::VaultLocked(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "/problems/vault-locked",
                "Service Unavailable",
            ),
            ApiError::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "about:blank",
                "Internal Server Error",
            ),
        }
    }
}

/// Занятые имена для `detail` (до 5, как заданы в запросе).
fn term_conflict_names(c: &[zam_store::TermConflict]) -> String {
    let mut names: Vec<String> = Vec::new();
    for x in c {
        let n = format!("«{}» (термин «{}»)", x.matched, x.title);
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names.truncate(5);
    names.join(", ")
}

/// Кто снимает копию — для `detail` 409 `/problems/backup-running`.
fn backup_by_text(by: crate::backup::runner::RunBy) -> &'static str {
    match by {
        crate::backup::runner::RunBy::WebUi => "из WebUI",
        crate::backup::runner::RunBy::Schedule => "по расписанию",
        crate::backup::runner::RunBy::Update => "перед обновлением сервера",
    }
}

/// Пояснение состояния запроса доступа для `detail`.
fn access_state_text(state: &str) -> &'static str {
    match state {
        "pending" => "запрос ждёт подтверждения владельца",
        "rejected" => "запрос отклонён владельцем",
        "revoked" => "доступ отозван владельцем",
        _ => "доступа нет",
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound => ApiError::NotFound,
            StoreError::Conflict(m) => ApiError::conflict(m),
            // устаревшая ревизия записи журнала (§11.3): 409 с текущей ревизией `rev`
            e @ StoreError::StaleRevision { current, .. } => {
                let mut extra = Map::new();
                extra.insert("rev".into(), json!(current));
                ApiError::Conflict {
                    detail: e.to_string(),
                    extra,
                }
            }
            // клиентская связь `derived_from` на идею — 422 в `POST /edges` и `links` (M5.7 §4)
            e @ StoreError::IdeaLinkDenied => ApiError::Unprocessable(e.to_string()),
            StoreError::BadInput(m) => ApiError::BadRequest(m),
            StoreError::TermConflict(c) => ApiError::TermConflict(c),
            StoreError::IdempotencyMismatch(m) => ApiError::IdempotencyMismatch(m),
            StoreError::Certainty(c) => ApiError::Certainty(c),
            StoreError::ReportImmutable => ApiError::ReportImmutable,
            other => ApiError::Internal(other.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, kind, title) = self.parts();
        if let ApiError::Internal(d) = &self {
            tracing::error!(detail = %d, "внутренняя ошибка");
        }
        let mut body = json!({
            "type": kind,
            "title": title,
            "status": status.as_u16(),
            "detail": self.to_string(),
        });
        if let (
            ApiError::Conflict { extra, .. }
            | ApiError::PossibleDuplicate { extra, .. }
            | ApiError::UnprocessableWith { extra, .. },
            Value::Object(o),
        ) = (&self, &mut body)
        {
            for (k, v) in extra {
                // стандартные поля problem не перекрываются
                o.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        if let (ApiError::CheckRunning { run }, Value::Object(o)) = (&self, &mut body) {
            o.insert("run".into(), json!(run.to_string()));
        }
        if let (ApiError::TermConflict(c), Value::Object(o)) = (&self, &mut body) {
            o.insert("conflicts".into(), json!(c));
        }
        if let (ApiError::AlreadyAnswered { decision_id }, Value::Object(o)) = (&self, &mut body) {
            o.insert("decision_id".into(), json!(decision_id));
        }
        if let (ApiError::AlreadyDecided { task_id }, Value::Object(o)) = (&self, &mut body) {
            o.insert("task_id".into(), json!(task_id));
        }
        if let (ApiError::TaskClaimed(c), Value::Object(o)) = (&self, &mut body) {
            o.insert("claimed_by".into(), json!(c));
        }
        if let (ApiError::BackupRunning(r), Value::Object(o)) = (&self, &mut body) {
            o.insert("running".into(), json!(r));
        }
        if let (ApiError::PurgeRunning(r), Value::Object(o)) = (&self, &mut body) {
            o.insert("running".into(), r.clone());
        }
        if let (ApiError::UpdateRunning { job, .. }, Value::Object(o)) = (&self, &mut body) {
            o.insert("job".into(), job.clone());
        }
        if let (
            ApiError::TooManyRequests {
                code: Some(code), ..
            },
            Value::Object(o),
        ) = (&self, &mut body)
        {
            o.insert("code".into(), json!(code));
        }
        if let (ApiError::Certainty(c), Value::Object(o)) = (&self, &mut body) {
            o.insert("code".into(), json!(c.code()));
        }
        if let (ApiError::SecretContextChanged(_), Value::Object(o)) = (&self, &mut body) {
            o.insert(
                "code".into(),
                json!(crate::api::secret_restore::SECRET_CONTEXT_CHANGED),
            );
        }
        if let (ApiError::SecretsDetected { hits, .. }, Value::Object(o)) = (&self, &mut body) {
            o.insert("code".into(), json!(crate::api::secrets::SECRETS_DETECTED));
            o.insert(
                crate::api::secrets::SECRETS_DETECTED.into(),
                Value::Array(hits.clone()),
            );
        }
        if let (ApiError::SolutionAccess { guid, state }, Value::Object(o)) = (&self, &mut body) {
            o.insert("state".into(), json!(state));
            o.insert("agent_solution_id".into(), json!(guid));
        }
        if let (
            ApiError::TokenScope {
                guid: Some(guid), ..
            },
            Value::Object(o),
        ) = (&self, &mut body)
        {
            o.insert("agent_solution_id".into(), json!(guid));
        }
        if let (ApiError::TeamRole(role), Value::Object(o)) = (&self, &mut body) {
            o.insert("role".into(), json!(role));
        }
        if let (ApiError::TeamShareTooLarge { limit }, Value::Object(o)) = (&self, &mut body) {
            o.insert("code".into(), json!("share_too_large"));
            o.insert("limit".into(), json!(limit));
        }
        let mut resp = (status, Json(body)).into_response();
        let h = resp.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        match self {
            ApiError::RateLimited { retry_after_s }
            | ApiError::TooManyRequests { retry_after_s, .. }
            | ApiError::Busy { retry_after_s }
            | ApiError::ExportBusy { retry_after_s }
            | ApiError::PdfBusy { retry_after_s }
            | ApiError::ShuttingDown { retry_after_s } => {
                h.insert(header::RETRY_AFTER, HeaderValue::from(retry_after_s));
            }
            // RFC 9110 §15.5.2: 401 обязан нести схему.
            ApiError::Unauthorized => {
                h.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            _ => {}
        }
        resp
    }
}

/// Обработчик неизвестных маршрутов.
pub async fn not_found() -> ApiError {
    ApiError::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Текст паники (с фрагментом заметки) не попадает ни в подробности 500, ни в ответ.
    #[tokio::test]
    async fn aborted_hides_panic_message() {
        let e = tokio::task::spawn_blocking(|| panic!("SECRET-MARKER ghp_abc"))
            .await
            .unwrap_err();
        let err = ApiError::aborted("рендер", &e);
        let ApiError::Internal(d) = &err else {
            panic!("ожидалась Internal");
        };
        assert!(!d.contains("SECRET-MARKER"), "{d}");
        assert!(d.contains("panic = true"), "{d}");
        assert!(!err.to_string().contains("SECRET-MARKER"));
    }

    /// Неизменность отчёта из хранилища — 409 `/problems/report-immutable`, а не 500.
    #[test]
    fn report_immutable_is_409() {
        let e = ApiError::from(StoreError::ReportImmutable);
        assert!(matches!(e, ApiError::ReportImmutable));
        let (status, kind, _) = e.parts();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(kind, "/problems/report-immutable");
    }
}
