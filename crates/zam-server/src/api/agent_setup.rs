//! Подключение агента (§14, §15.5; задача 11 M4).
//!
//! ```text
//! GET /agent-setup?agent=claude|agents|codex|kimi&solution=<guid|new|auto>&name=&mcp=&hooks=
//!                  &rules_write=&lang=ru|en&token=&token_placeholder=&migrate=&local=&compact=
//!   → 200 {version, agent, lang, url, block, tokens, tokens_exact, warnings, template_custom,
//!          solution_toml?, solution?, mcp_json?, claude_settings?, codex_hooks?,
//!          kimi_mcp_json?, kimi_config?,
//!          install: {windows, linux}, init_cmd: {linux, windows}, migration_prompt?}
//! GET /agent-guide?lang=ru|en → 200 text/markdown (полный протокол §9.3, §14)
//! POST /admin/agent-setup/preview {agent, lang, template}
//!   → 200 {block, tokens, warnings, version, version_next}
//! ```
//!
//! - `preview` (администратор, «Настройки → Шаблон инструкции», задача 13) — блок из
//!   несохранённого шаблона с подстановками для примера решения: проверка — как у
//!   `PATCH /admin/settings` (400 с причиной), `version_next` — версия после сохранения
//!   (`version`, если текст совпадает с действующим).
//!
//! - Доступ — токен (любой, `ro` тоже) или сессия WebUI (администратор или пользователь).
//!   `token=` — только сессии WebUI (по токену — 400): открытый текст токена подставляется в
//!   `install` и `init_cmd`, в `block` и `mcp_json` токена нет никогда (`mcp_json` — stdio
//!   `zam mcp`, M6 §7.1).
//!   Параметр — для вызовов API: токен в адресе виден журналам прокси; сам WebUI его не
//!   передаёт, а подставляет токен вместо заглушки `<токен>` в браузере (задача 13 fix
//!   round 1, I-1). Ответ — с `Cache-Control: no-store`.
//! - `url` — `server.public_url`, иначе схема и `Host` запроса плюс `server.base_path`.
//! - `solution`: `auto` (по умолчанию) — без решения (его создаст `zam init`); `new` — новый
//!   GUID (v7); GUID — указанное решение. Имя — `name`, иначе имя из реестра (владельцу и
//!   администратору), иначе `Solution`.
//! - `mcp`, `hooks` — по умолчанию `true`; `rules_write` — по умолчанию настройка сервера
//!   `rules.agent_write`. Хуков у `agents` нет (AGENTS.md без хуков Codex).
//! - `agent=kimi` (M8, признак `agent_kimi`): блок — шаблон Codex (общий `AGENTS.md`); вместо
//!   `mcp_json` — `kimi_mcp_json` (`.kimi-code/mcp.json` проекта), хуки — `kimi_config` (текст
//!   `[[hooks]]` пользовательского `~/.kimi-code/config.toml`: хуки Kimi общие для всех проектов
//!   пользователя); `init_cmd` — `zam init --agent kimi`.
//! - `version` — текущая версия блока сервера ([`agent_setup::current_version`]).
//! - `migrate=true` (M7.6 §9.1, признак `agent_setup_migrate`) — ещё `migration_prompt`: задание
//!   агенту на перенос проекта в память ([`agent_setup::migrate`]) для того же агента, решения и
//!   языка; токена в нём нет никогда (и с `token=`). Без параметра или с `false` ответ прежний.
//! - `local=true` (M7.6 §9.5 п. 3, признак `agent_setup_local`, «Подключить локально»): у
//!   `claude` — `init_cmd` с `--block-to local --exclude-local` (блок прежний, с адресом: он ляжет
//!   в исключённый из git `CLAUDE.local.md`), у `agents`/`codex` — блок без строки
//!   `ZeroAIMemoryUrl=` и `init_cmd` с `--url-to home --exclude-local`; задание на перенос — с
//!   тем же однострочником. Без параметра или с `false` ответ прежний байт в байт.
//! - `compact=auto|<токенов>` (M8.5 §3 п. 2, признак `fresh_context`): `init_cmd` (и
//!   однострочник задания на перенос) — с `--compact <значение>` перед `--yes` (у `agents` — без
//!   флага: хуков и порога у AGENTS.md нет); значение — как у `zam init --compact` (`auto`,
//!   100000–1000000, `150k`), иное — 400. Без параметра ответ прежний.
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{SolutionGuid, looks_like_token};

use super::query;
use super::scope::RULES_AGENT_WRITE;
use crate::agent_setup::migrate::MigrateCtx;
use crate::agent_setup::{self, AgentKind, BlockCtx, InitCmd, Lang, SolutionRef};
use crate::app::AppState;
use crate::auth::{AdminOnly, Client, Principal, target_user_id};
use crate::error::ApiError;

/// Имя решения без указания.
const DEFAULT_NAME: &str = "Solution";
/// Предел длины имени решения, символов (как у `POST /solutions`, §11.6).
const NAME_MAX_CHARS: usize = zam_core::SOLUTION_NAME_MAX_CHARS;
/// Бюджет блока инструкции, токенов (§14.2); больше — `warnings`.
const BLOCK_TOKENS_MAX: usize = 500;
/// Предел длины `Host`, байт.
const HOST_MAX: usize = 255;

#[derive(Deserialize)]
pub struct SetupQuery {
    agent: Option<String>,
    solution: Option<String>,
    name: Option<String>,
    mcp: Option<bool>,
    hooks: Option<bool>,
    rules_write: Option<bool>,
    lang: Option<String>,
    token: Option<String>,
    /// Без `token=`: в `init_cmd` — `--token '<токен>'` (заглушку подставляет WebUI).
    token_placeholder: Option<bool>,
    /// Задание агенту на перенос проекта (`migration_prompt`).
    migrate: Option<bool>,
    /// «Подключить локально»: флаги `zam init` без следа в репозитории, блок без адреса у
    /// `agents`/`codex`.
    local: Option<bool>,
    /// Порог сжатия контекста агента (M8.5 §3 п. 2): `auto` или число токенов — `--compact` в
    /// `init_cmd` (иное — 400).
    compact: Option<String>,
}

fn parse_agent(raw: Option<&str>) -> Result<AgentKind, ApiError> {
    match raw {
        None => Ok(AgentKind::Claude),
        Some(s) => AgentKind::parse(s)
            .ok_or_else(|| ApiError::BadRequest("agent: claude, agents, codex или kimi".into())),
    }
}

pub(crate) fn parse_lang(raw: Option<&str>) -> Result<Lang, ApiError> {
    match raw {
        None => Ok(Lang::Ru),
        Some(s) => Lang::parse(s).ok_or_else(|| ApiError::BadRequest("lang: ru или en".into())),
    }
}

/// Внешний адрес сервера без замыкающего `/`.
pub(crate) fn public_url(
    st: &AppState,
    headers: &HeaderMap,
    client: Client,
) -> Result<String, ApiError> {
    if let Some(u) = st
        .cfg
        .server
        .public_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Ok(u.trim_end_matches('/').to_string());
    }
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|h| {
            !h.is_empty()
                && h.len() <= HOST_MAX
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:[]_".contains(&b))
        })
        .ok_or_else(|| {
            ApiError::BadRequest(
                "нет корректного заголовка Host: задайте server.public_url в конфигурации".into(),
            )
        })?;
    let scheme = if client.https { "https" } else { "http" };
    Ok(format!("{scheme}://{host}{}", st.cfg.server.base_path))
}

fn valid_name(raw: &str) -> Result<String, ApiError> {
    let n = raw.trim();
    if n.is_empty() || n.chars().count() > NAME_MAX_CHARS || n.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(format!(
            "name: непустое, до {NAME_MAX_CHARS} символов, без управляющих"
        )));
    }
    Ok(n.to_string())
}

/// Решение запроса (`auto` — нет) и есть ли оно в реестре.
async fn solution(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    q: &SetupQuery,
) -> Result<(Option<SolutionRef>, bool), ApiError> {
    let name = q.name.as_deref().map(valid_name).transpose()?;
    let guid = match q.solution.as_deref().map(str::trim) {
        None | Some("auto") => return Ok((None, false)),
        Some("new") => SolutionGuid::new_v7(),
        Some(g) => g.parse::<SolutionGuid>().map_err(|_| {
            ApiError::BadRequest("solution: GUID решения (UUID с дефисами), new или auto".into())
        })?,
    };
    let info = st.system.get_solution(&guid).await?;
    let registered = info.is_some();
    let name = match name {
        Some(n) => n,
        None => {
            let user = target_user_id(st, p, headers)?;
            let admin = p.is_admin();
            match info {
                Some(i) if admin || i.owner_id == user => i.name,
                _ => DEFAULT_NAME.into(),
            }
        }
    };
    Ok((
        Some(SolutionRef {
            guid: guid.to_string(),
            name,
        }),
        registered,
    ))
}

pub async fn setup(
    State(st): State<AppState>,
    p: Principal,
    client: Client,
    headers: HeaderMap,
    q: Result<Query<SetupQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = query(q)?;
    let agent = parse_agent(q.agent.as_deref())?;
    let lang = parse_lang(q.lang.as_deref())?;
    let token = match (q.token.as_deref().map(str::trim), &p) {
        (None | Some(""), _) => None,
        // сессия WebUI (администратор или пользователь) подставляет только что выпущенный токен
        (Some(t), p) if p.is_human() && looks_like_token(t) => Some(t.to_string()),
        (Some(_), p) if p.is_human() => {
            return Err(ApiError::BadRequest("token: токен вида zam_…".into()));
        }
        (Some(_), _) => {
            return Err(ApiError::BadRequest(
                "token= передаёт только сессия WebUI при выпуске токена".into(),
            ));
        }
    };
    let url = public_url(&st, &headers, client)?;
    let (sol, registered) = solution(&st, &p, &headers, &q).await?;
    let rules_write = match q.rules_write {
        Some(v) => v,
        None => st
            .system
            .get_setting::<bool>(RULES_AGENT_WRITE)
            .await?
            .unwrap_or(false),
    };
    let mcp = q.mcp.unwrap_or(true);
    let hooks = q.hooks.unwrap_or(true);
    let version = agent_setup::current_version(&st.system).await?;
    let (template, custom) = agent_setup::template(&st.system, agent, lang).await?;
    let local = q.local.unwrap_or(false);
    // порог сжатия (M8.5): то же значение, что принимает `zam init --compact`
    let compact = match q.compact.as_deref().filter(|c| !c.trim().is_empty()) {
        None => None,
        Some(c) => Some(agent_setup::compact_value(c).ok_or_else(|| {
            ApiError::BadRequest("compact: auto или число токенов 100000–1000000".into())
        })?),
    };
    let block = agent_setup::render_block(
        &template,
        version,
        &BlockCtx {
            url: &url,
            solution: sol.as_ref(),
            rules_write,
            lang,
        },
    );
    // «Подключить локально» у AGENTS.md/Codex: адрес — в домашнем конфиге (`--url-to home`)
    let block = if local && agent != AgentKind::Claude {
        agent_setup::block_without_url(&block)
    } else {
        block
    };
    // размер блока — счётчиком чанкера (M6, задача 5): блок проверяется тестом по bge-m3, а
    // счётчик выдачи без модели — другая оценка (`EstimateCounter`) с иным разбросом
    let tokens = zam_store::count_tokens_chunker(&block);
    // бюджет блока (§14.2): шаблон администратора или длинный адрес могут его превысить
    let mut warnings = Vec::new();
    if tokens > BLOCK_TOKENS_MAX {
        warnings.push(format!(
            "блок — {tokens} токенов, больше {BLOCK_TOKENS_MAX}: сократите шаблон или адрес"
        ));
    }
    let mut out = json!({
        "version": version,
        "agent": agent.as_str(),
        "lang": lang.as_str(),
        "url": url,
        "tokens": tokens,
        "warnings": warnings,
        "tokens_exact": zam_store::token_counter_exact(),
        "template_custom": custom,
        "block": block,
        "install": agent_setup::install(&url, token.as_deref()),
        "init_cmd": agent_setup::init_cmd(&InitCmd {
            url: &url,
            token: token.as_deref().or(q
                .token_placeholder
                .unwrap_or(false)
                .then_some(agent_setup::TOKEN_PLACEHOLDER)),
            agent,
            solution: sol.as_ref(),
            registered,
            hooks,
            mcp,
            lang,
            local,
            compact: compact.as_deref(),
        }),
    });
    if q.migrate.unwrap_or(false) {
        // однострочник — тот же, что `init_cmd`, но без токена (§15.5)
        let init = agent_setup::init_sh(&InitCmd {
            url: &url,
            token: None,
            agent,
            solution: sol.as_ref(),
            registered,
            hooks,
            mcp,
            lang,
            local,
            compact: compact.as_deref(),
        });
        out["migration_prompt"] = json!(agent_setup::migrate::render(&MigrateCtx {
            url: &url,
            solution: sol.as_ref(),
            agent,
            lang,
            init: &init,
        }));
    }
    if let Some(s) = &sol {
        out["solution"] = json!({"agent_solution_id": s.guid, "name": s.name});
        out["solution_toml"] = json!(agent_setup::solution_toml(s));
    }
    if mcp {
        // Kimi Code — свой файл проекта `.kimi-code/mcp.json` (M8)
        match agent {
            AgentKind::Kimi => out["kimi_mcp_json"] = agent_setup::kimi_mcp_json(),
            _ => out["mcp_json"] = agent_setup::mcp_json(),
        }
    }
    if hooks {
        match agent {
            AgentKind::Claude => out["claude_settings"] = agent_setup::claude_settings(),
            AgentKind::Codex => out["codex_hooks"] = agent_setup::codex_hooks(),
            AgentKind::Kimi => out["kimi_config"] = json!(agent_setup::kimi_config()),
            AgentKind::Agents => {}
        }
    }
    // умолчание посредника памяти «включать при подключении проекта» (M9.1 §6.1): `zam init` без
    // `--proxy` следует ему (§4.2)
    out["proxy"] = json!({ "default_enabled": st.proxy_default() });
    // ответ может нести открытый токен (`token=`) и в любом случае — адрес и решение: в кэши
    // браузера и прокси не кладётся (задача 13 fix round 1, I-1)
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(out),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewReq {
    agent: Option<String>,
    lang: Option<String>,
    template: String,
}

/// Решение примера в предпросмотре шаблона.
const PREVIEW_SOLUTION_GUID: &str = "00000000-0000-0000-0000-000000000000";

/// `POST /admin/agent-setup/preview` — блок из несохранённого шаблона.
pub async fn preview(
    _: AdminOnly,
    State(st): State<AppState>,
    client: Client,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let req: PreviewReq = super::parse_body(&body)?;
    let agent = parse_agent(req.agent.as_deref())?;
    let lang = parse_lang(req.lang.as_deref())?;
    let template = agent_setup::validate_template(&req.template)
        .map_err(|e| ApiError::BadRequest(format!("template: {e}")))?;
    let url = public_url(&st, &headers, client)?;
    let rules_write = st
        .system
        .get_setting::<bool>(RULES_AGENT_WRITE)
        .await?
        .unwrap_or(false);
    let version = agent_setup::current_version(&st.system).await?;
    let (current, _) = agent_setup::template(&st.system, agent, lang).await?;
    let version_next = if current == template {
        version
    } else {
        version.saturating_add(1)
    };
    let example = SolutionRef {
        guid: PREVIEW_SOLUTION_GUID.into(),
        name: match lang {
            Lang::Ru => "Пример".into(),
            Lang::En => "Example".into(),
        },
    };
    let block = agent_setup::render_block(
        &template,
        version_next,
        &BlockCtx {
            url: &url,
            solution: Some(&example),
            rules_write,
            lang,
        },
    );
    // размер блока — счётчиком чанкера (M6, задача 5): блок проверяется тестом по bge-m3, а
    // счётчик выдачи без модели — другая оценка (`EstimateCounter`) с иным разбросом
    let tokens = zam_store::count_tokens_chunker(&block);
    let mut warnings = Vec::new();
    if tokens > BLOCK_TOKENS_MAX {
        warnings.push(format!(
            "блок — {tokens} токенов, больше {BLOCK_TOKENS_MAX}: сократите шаблон"
        ));
    }
    Ok(Json(json!({
        "block": block,
        "tokens": tokens,
        "warnings": warnings,
        "version": version,
        "version_next": version_next,
    })))
}

#[derive(Deserialize)]
pub struct GuideQuery {
    lang: Option<String>,
    brief: Option<bool>,
}

/// `GET /agent-guide` — полный Markdown; `?brief=true` — краткий протокол для CLI.
pub async fn guide(
    _: Principal,
    q: Result<Query<GuideQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = query(q)?;
    let lang = parse_lang(q.lang.as_deref())?;
    let mut r = agent_setup::guide(lang, q.brief == Some(true)).into_response();
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    Ok(r)
}
