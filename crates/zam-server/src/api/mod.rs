//! Маршруты HTTP API.
pub mod admin;
pub mod agent_setup;
pub mod agent_view;
pub mod backups;
pub mod big_body;
pub mod blobs;
pub mod cache;
pub(crate) mod chat;
pub mod check;
pub mod code;
pub(crate) mod context_receipts;
pub mod doc_import;
pub mod doc_locator;
pub mod doc_retry;
pub mod downloads;
pub mod entries;
pub mod feedback;
pub mod files;
pub mod glossary;
pub mod graph;
pub mod health;
pub(crate) mod human;
pub mod ideas;
pub mod index;
pub mod insights;
pub mod nodes;
pub(crate) mod observations;
pub mod ocr;
pub mod opened;
pub mod previews;
pub mod proposals;
pub mod proxy_settings;
pub mod proxy_steps;
pub mod purge;
pub mod questions;
pub mod read;
pub mod read_focus;
pub mod recall;
pub mod recognize;
mod reflection;
pub mod releases;
pub mod render;
pub mod reports;
pub mod scope;
pub mod search;
pub mod secret_restore;
pub mod secrets;
pub mod sessions;
pub mod similar;
pub mod snapshot;
pub mod solutions;
pub mod spaces;
pub mod subagents;
pub mod tasks;
pub mod team;
pub mod transfer;
pub mod triggers;
pub mod update;
pub mod user_settings;
pub mod vault;
pub mod works;
pub mod works_admin;
pub mod works_model;

use axum::Router;
use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::extract::Query;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::{delete, get, patch, post, put};
use serde::de::DeserializeOwned;
use zam_core::Id;

use crate::app::AppState;
use crate::auth::admin as login;
use crate::auth::user as user_auth;
use crate::config::{LimitsSection, ServerConfig};
use crate::error::ApiError;

/// Запас на JSON-обёртку тела записи заметки, байт.
const JSON_OVERHEAD: usize = 64 * 1024;

/// Предел тела запроса записи заметки. Текст заметки проверяется отдельно
/// (`note_max_bytes`); экранирование JSON (`\n`, `\r`, `\"`) может удвоить
/// размер, поэтому тело — до двух пределов заметки плюс запас.
fn note_body_limit(l: &LimitsSection) -> DefaultBodyLimit {
    DefaultBodyLimit::max(note_body_max(l))
}

/// Предел тела с текстом заметки, байт: два предела заметки плюс запас (тот же у `/mcp`).
pub(crate) fn note_body_max(l: &LimitsSection) -> usize {
    l.note_max_bytes
        .saturating_mul(2)
        .saturating_add(JSON_OVERHEAD)
}

/// Запас на заголовки частей и поле `node` в multipart загрузки вложения, байт.
const MULTIPART_OVERHEAD: usize = 1024 * 1024;

/// Предел тела `POST|GET /spaces/{space}/entries` для слоя маршрута: multipart отчёта (часть
/// `meta` — до [`note_body_max`] плюс [`reports::META_OVERHEAD`], файлы — потоком по
/// `reports.max_total_bytes` и `limits.blob_max_bytes`, 413) и запас на заголовки частей. JSON
/// обработчик читает сам с пределом [`entries_json_max`].
fn entries_body_limit(c: &ServerConfig) -> DefaultBodyLimit {
    let files = usize::try_from(c.reports.max_total_bytes).unwrap_or(usize::MAX);
    DefaultBodyLimit::max(
        note_body_max(&c.limits)
            .saturating_add(reports::META_OVERHEAD)
            .saturating_add(files)
            .saturating_add(MULTIPART_OVERHEAD),
    )
}

/// Предел JSON-тела `POST /spaces/{space}/entries`, байт: запись журнала — до [`note_body_max`]
/// (больше — 413, как раньше), отчёт MCP — ещё файлы в base64 (`⌈mcp_max_bytes · 4/3⌉`) и запас.
pub(crate) fn entries_json_max(c: &ServerConfig) -> usize {
    let b64 = c.reports.mcp_max_bytes.div_ceil(3).saturating_mul(4);
    note_body_max(&c.limits)
        .saturating_add(usize::try_from(b64).unwrap_or(usize::MAX))
        .saturating_add(JSON_OVERHEAD)
}

/// Предел тела `POST /blobs`: само вложение проверяется потоком по
/// `blob_max_bytes` (413), слой отсекает лишь заведомо большие тела.
fn blob_body_limit(l: &LimitsSection) -> DefaultBodyLimit {
    DefaultBodyLimit::max(l.blob_max_bytes.saturating_add(MULTIPART_OVERHEAD))
}

/// Маршруты под `/api/v1` (без `/mcp`: его инструменты зовут этот роутер изнутри).
pub fn router(state: &AppState) -> Router<AppState> {
    memory_routes(&state.cfg)
        // записи в память с `X-Zam-Session` — счётчик сессии (одна точка, R1)
        .route_layer(from_fn_with_state(
            state.clone(),
            sessions::count_memory_writes,
        ))
        .merge(service_routes(&state.cfg))
}

/// Маршруты записи в память (и чтения тех же ресурсов): узлы, вложения, записи журналов,
/// связи, Vault, кэш выжимок (`POST /cache`, `DELETE /cache/{id}`, `promote`; чтение кэша —
/// в [`service_routes`]). Изменяющие запросы с `X-Zam-Session` считает
/// [`sessions::count_memory_writes`]; оценка записи (`/feedback`) — не запись в память.
/// Любой новый путь записи в память — сюда (решение контроллера R12); MCP ([`crate::mcp`])
/// вызывает эти маршруты через внутренний `Router`.
fn memory_routes(cfg: &ServerConfig) -> Router<AppState> {
    let limits = &cfg.limits;
    let note_limit = note_body_limit(limits);
    Router::new()
        .route(
            "/api/v1/nodes",
            post(nodes::write::create).layer(note_limit),
        )
        .route(
            "/api/v1/nodes/{id}",
            get(nodes::read::by_id)
                .put(nodes::write::replace)
                .patch(nodes::write::patch)
                .delete(nodes::write::remove)
                .layer(note_limit),
        )
        .route("/api/v1/nodes/{id}/move", post(nodes::write::move_to))
        .route(
            "/api/v1/nodes/{id}/rule-move",
            post(nodes::write::rule_move),
        )
        .route("/api/v1/nodes/{id}/restore", post(nodes::write::restore))
        .route("/api/v1/nodes/{id}/revert", post(nodes::history::revert))
        .route(
            "/api/v1/spaces/{space}/entries",
            get(entries::list)
                .post(entries::create)
                .layer(entries_body_limit(cfg)),
        )
        .route(
            "/api/v1/spaces/{space}/entries/counts",
            get(entries::counts),
        )
        .route(
            "/api/v1/entries/{id}",
            get(entries::get)
                .patch(entries::patch)
                .delete(entries::remove)
                .layer(note_limit),
        )
        .route("/api/v1/spaces/{space}/glossary", get(glossary::get))
        .route("/api/v1/entries/{id}/restore", post(entries::restore))
        .route("/api/v1/entries/{id}/answer", post(questions::answer))
        .route("/api/v1/entries/{id}/claim", post(tasks::claim))
        .route("/api/v1/entries/{id}/propose", post(ideas::propose))
        .route("/api/v1/entries/{id}/decide", post(ideas::decide))
        .route("/api/v1/entries/{id}/adopt", post(ideas::adopt))
        .route("/api/v1/entries/{id}/review", post(ideas::review))
        .route("/api/v1/entries/{id}/release", post(tasks::release))
        .route(
            "/api/v1/entries/{id}/supersede",
            post(insights::supersede).layer(note_limit),
        )
        .route("/api/v1/entries/{id}/retract", post(insights::retract))
        .route(
            "/api/v1/spaces/{space}/vault",
            get(vault::list).post(vault::create),
        )
        .route(
            "/api/v1/vault/{id}",
            get(vault::get).patch(vault::patch).delete(vault::remove),
        )
        .route("/api/v1/vault/{id}/move", post(vault::move_to))
        .route("/api/v1/edges", post(graph::create))
        .route("/api/v1/edges/{id}", delete(graph::remove))
        .route(
            "/api/v1/blobs",
            post(blobs::upload).layer(blob_body_limit(limits)),
        )
        .route(
            "/api/v1/nodes/{id}/attachments/{sha256}/{filename}",
            delete(blobs::remove),
        )
        // импорт пространства (M6 §12б.5): тело — zip потоком в файл со своим пределом
        // `import.max_bytes` (обработчик читает `Body` сам, общий предел тела не действует);
        // ответ 202 — задание, ход — `GET /spaces/{space}/imports/{job}`
        .route(
            "/api/v1/spaces/{space}/import",
            post(transfer::import::import).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/v1/cache", post(cache::put))
        .route("/api/v1/cache/{id}", delete(cache::remove))
        .route("/api/v1/cache/{id}/promote", post(cache::promote))
        // импорт документов (M8.6 §4): запись выбранных файлов анализа заметками
        .route(
            "/api/v1/spaces/{space}/docs/import/commit",
            post(doc_import::commit),
        )
}

/// Предел тела `PUT /code/files`, `POST /code/impact` — `code.max_request_bytes`; у
/// `POST /code/sync` свой — манифест на `code.max_files` путей ([`code::sync_body_max`]). Больше —
/// 413 с пределом в `detail`.
fn code_body_limit(c: &ServerConfig) -> DefaultBodyLimit {
    DefaultBodyLimit::max(usize::try_from(c.code.max_request_bytes).unwrap_or(usize::MAX))
}

/// Остальные маршруты: служебные, чтение, поиск, сессии, администрирование, карта кода.
fn service_routes(cfg: &ServerConfig) -> Router<AppState> {
    let code_limit = code_body_limit(cfg);
    Router::new()
        // карта кода (M5.6): производные данные, не запись памяти — `memory_writes` не растёт
        .route("/api/v1/code", delete(code::clear))
        .route(
            "/api/v1/code/sync",
            post(code::sync).layer(DefaultBodyLimit::max(code::sync_body_max(&cfg.code))),
        )
        .route(
            "/api/v1/code/files",
            get(code::files).put(code::put_files).layer(code_limit),
        )
        .route("/api/v1/code/status", get(code::status))
        .route("/api/v1/code/map", get(code::map))
        .route("/api/v1/code/symbols", get(code::symbols))
        .route("/api/v1/code/symbols/{id}", get(code::symbol))
        .route("/api/v1/code/impact", post(code::impact).layer(code_limit))
        // ночная проверка памяти (M7.3 §6.4–§6.5): чтение и ручной прогон — не запись памяти
        .route("/api/v1/check/status", get(check::status))
        .route("/api/v1/check/runs", get(check::runs))
        .route("/api/v1/check/runs/{id}", get(check::run))
        .route("/api/v1/check/run", post(check::start))
        .route("/api/v1/check/accept", post(check::accept))
        // ручные пробы и снятие (M7.4 §7.6 п. 3): набор проверки, не запись памяти
        .route(
            "/api/v1/check/probes",
            get(check::probes).post(check::create_probe),
        )
        .route("/api/v1/check/probes/{id}", delete(check::retire_probe))
        .route("/api/v1/health", get(health::health))
        .route("/api/v1/ready", get(health::ready))
        .route("/api/v1/auth/login", post(login::login))
        .route("/api/v1/auth/logout", post(login::logout))
        .route("/api/v1/auth/me", get(login::me))
        .route("/api/v1/auth/password", post(user_auth::change_password))
        .route(
            "/api/v1/auth/tokens",
            get(user_auth::list_tokens).post(user_auth::issue_token),
        )
        .route("/api/v1/auth/tokens/{id}", delete(user_auth::revoke_token))
        .route(
            "/api/v1/auth/settings",
            get(user_settings::get_own).patch(user_settings::patch_own),
        )
        // локальные модели (M7.3 §6.2 пп. 8, 9; M8.10 §17.6г): только человек, токену — 403
        .route("/api/v1/models/test", post(works_model::test))
        .route("/api/v1/works/calls", get(works_model::calls))
        // очередь внутренних работ (M7.3 §6.3): итог — пробы и предложения, не знания (вне
        // `memory_routes`); ручной запуск — только человек
        .route("/api/v1/works", get(works::list))
        .route("/api/v1/works/usage", get(works::usage))
        .route("/api/v1/works/run", post(works::run))
        .route("/api/v1/works/runs/{run}", get(works::run_state))
        .route("/api/v1/works/{id}/result", post(works::result))
        .route("/api/v1/works/{id}/release", post(works::release))
        // кандидаты в Rules (M7.3 §6.7): предложения человеку, не память — заметку создаёт
        // только принятие человеком (`accept`, тем же кодом, что заметка WebUI)
        .route(
            "/api/v1/proposals",
            get(proposals::list).post(proposals::create),
        )
        .route("/api/v1/proposals/counts", get(proposals::counts))
        .route("/api/v1/proposals/{id}", get(proposals::get))
        .route("/api/v1/proposals/{id}/accept", post(proposals::accept))
        .route("/api/v1/proposals/{id}/decline", post(proposals::decline))
        .route("/api/v1/proposals/{id}/withdraw", post(proposals::withdraw))
        // «Объяснить» (M7.7 §13.4): объяснение предложения моделью или агентом, «Отмена»
        .route(
            "/api/v1/proposals/{id}/explain",
            post(proposals::explain_post),
        )
        .route(
            "/api/v1/proposals/{id}/explain/cancel",
            post(proposals::explain_cancel),
        )
        .route("/api/v1/team", get(team::get))
        .route("/api/v1/team/return", post(team::return_copy))
        .route("/api/v1/team/reviews", get(team::reviews))
        .route("/api/v1/team/reviews/{id}", get(team::review_get))
        .route(
            "/api/v1/team/reviews/{id}/files/{sha256}/{filename}",
            get(team::review_file),
        )
        .route(
            "/api/v1/team/reviews/{id}/decide",
            post(team::review_decide),
        )
        .route(
            "/api/v1/admin/team",
            get(team::admin_get).patch(team::admin_patch),
        )
        .route("/api/v1/admin/team/members", get(team::members))
        .route(
            "/api/v1/admin/team/members/{user_id}",
            put(team::set_member),
        )
        .route("/api/v1/spaces", get(spaces::list))
        .route("/api/v1/spaces/{space}/tree", get(spaces::tree))
        // анализ импорта документов (M8.6 §4): не запись памяти — файлы во временный каталог;
        // тело — пакет до 50 файлов (`doc_import::body_max`)
        .route(
            "/api/v1/spaces/{space}/docs/import/preview",
            post(doc_import::preview).layer(DefaultBodyLimit::max(doc_import::body_max(
                cfg.limits.blob_max_bytes,
            ))),
        )
        // число записей разделов (M7 §5.3): чтение, не запись памяти
        .route("/api/v1/spaces/{space}/counts", get(spaces::counts))
        // проверка похожих на будущий insight (M8.7, задача 6): ничего не пишет
        .route(
            "/api/v1/spaces/{space}/entries/similar",
            post(similar::similar).layer(note_body_limit(&cfg.limits)),
        )
        // экспорт пространства (M6 §12б.5): чтение, не запись памяти
        .route(
            "/api/v1/spaces/{space}/export",
            get(transfer::export::export),
        )
        // ход задания импорта (M6 §12б.5): чтение, не запись памяти
        .route(
            "/api/v1/spaces/{space}/imports/{job}",
            get(transfer::import::status),
        )
        .route(
            "/api/v1/solutions",
            get(solutions::list).post(solutions::register),
        )
        .route(
            "/api/v1/solutions/{guid}",
            get(solutions::get).patch(solutions::rename),
        )
        .route("/api/v1/solutions-trash", get(solutions::trash))
        .route("/api/v1/solutions/{guid}/trash", post(solutions::remove))
        .route("/api/v1/solutions/{guid}/restore", post(solutions::restore))
        .route(
            "/api/v1/solutions/{guid}/access",
            get(solutions::access_list),
        )
        .route(
            "/api/v1/solutions/{guid}/access/{user}/approve",
            post(solutions::approve),
        )
        .route(
            "/api/v1/solutions/{guid}/access/{user}/mode",
            post(solutions::mode),
        )
        .route(
            "/api/v1/solutions/{guid}/access/{user}/reject",
            post(solutions::reject),
        )
        .route(
            "/api/v1/solutions/{guid}/access/{user}/revoke",
            post(solutions::revoke),
        )
        // режим контекста проекта посредника памяти (M9.1 §6.1): выбор пользователя — правит
        // человек в WebUI, читает любой токен с доступом к решению
        .route("/api/v1/solutions/{guid}/proxy", put(proxy_settings::put))
        .route("/api/v1/nodes/by-path", get(nodes::read::by_path))
        // экспорт заметки в .md и .pdf (M8.6 §4): чтение, не запись памяти; `/notes/{id}/export` —
        // синоним пути из контракта спецификации
        .route("/api/v1/nodes/by-path/export", get(nodes::export::by_path))
        .route("/api/v1/nodes/{id}/export", get(nodes::export::by_id))
        .route("/api/v1/notes/{id}/export", get(nodes::export::by_id))
        .route("/api/v1/nodes/{id}/outline", get(nodes::read::outline))
        .route(
            "/api/v1/nodes/{id}/revisions",
            get(nodes::history::revisions),
        )
        .route(
            "/api/v1/nodes/{id}/revisions/{rev}",
            get(nodes::history::revision),
        )
        .route("/api/v1/nodes/{id}/diff", get(nodes::history::diff))
        .route("/api/v1/nodes/{id}/backlinks", get(graph::node_backlinks))
        .route("/api/v1/nodes/{id}/links", get(graph::node_links))
        .route("/api/v1/trash", get(nodes::write::trash))
        .route("/api/v1/entries/{id}/feedback", post(feedback::entry))
        .route("/api/v1/entries/{id}/revisions", get(entries::revisions))
        .route(
            "/api/v1/entries/{id}/backlinks",
            get(graph::entry_backlinks),
        )
        .route("/api/v1/entries/{id}/links", get(graph::entry_links))
        .route("/api/v1/vault/{id}/revisions", get(vault::revisions))
        .route("/api/v1/graph", get(graph::graph))
        .route("/api/v1/releases/{id}/compare", get(releases::compare))
        .route(
            "/api/v1/render",
            post(render::preview).layer(DefaultBodyLimit::max(render::RENDER_BODY_MAX)),
        )
        .route("/api/v1/render/highlight.css", get(render::highlight))
        .route("/api/v1/blobs/{sha256}/{filename}", get(blobs::download))
        // файлы отчёта (M5.5): только пара этой записи, только сессиям WebUI
        .route(
            "/api/v1/entries/{id}/attachments/{sha256}/{filename}",
            get(reports::view::attachment),
        )
        .route("/api/v1/previews/{sha256}", get(previews::preview))
        .route("/api/v1/nodes/{id}/attachments", get(blobs::list))
        // «Разобрать снова» (M8.10 §5.3): повтор разбора документов, не запись памяти
        .route(
            "/api/v1/spaces/{space}/attachments/retry",
            post(doc_retry::retry),
        )
        .route(
            "/api/v1/spaces/{space}/attachments/{doc}/pages",
            get(ocr::pages),
        )
        .route(
            "/api/v1/spaces/{space}/attachments/{doc}/pages/{page}",
            get(ocr::page),
        )
        .route("/api/v1/nodes/{id}/recognize", post(recognize::create))
        .route("/api/v1/spaces/{space}/recognize", get(recognize::list))
        .route(
            "/api/v1/spaces/{space}/recognize/{job}",
            get(recognize::get).delete(recognize::cancel),
        )
        .route(
            "/api/v1/spaces/{space}/recognize/{job}/retry",
            post(recognize::retry),
        )
        .route(
            "/api/v1/spaces/{space}/recognize/{job}/markdown",
            get(recognize::markdown_get),
        )
        .route(
            "/api/v1/spaces/{space}/recognize/{job}/take",
            post(recognize::take),
        )
        .route(
            "/api/v1/spaces/{space}/recognize/{job}/attach",
            post(recognize::attach),
        )
        .route("/api/v1/search", post(search::search))
        .route("/api/v1/search/dialog", post(search::dialog::ask))
        .route("/api/v1/read", post(read::read))
        // подсказки пишут только `usage` и `session_seen`, не память (R12)
        .route("/api/v1/recall", post(recall::recall))
        .route("/api/v1/cache", get(cache::list))
        .route("/api/v1/cache/{id}", get(cache::get))
        .route("/api/v1/triggers", get(triggers::list))
        // ссылки на файлы (M4.5 §6): состояние ссылок, не текст памяти — вне `memory_routes`
        .route("/api/v1/file-refs", get(files::index))
        // тела с хэшами символов (M5.6 §8) — до `code.max_request_bytes`, как загрузка карты
        .route(
            "/api/v1/files/changed",
            post(files::changed).layer(code_body_limit(cfg)),
        )
        .route(
            "/api/v1/files/verified",
            post(files::verified).layer(code_body_limit(cfg)),
        )
        .route(
            "/api/v1/reflection",
            post(reflection::handle).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/api/v1/chat",
            post(chat::handle).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/api/v1/human/assignments",
            post(human::handle).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/api/v1/sessions",
            get(sessions::list).post(sessions::create),
        )
        .route("/api/v1/sessions/unattributed", get(sessions::unattributed))
        .route(
            "/api/v1/sessions/{id}",
            get(sessions::get).patch(sessions::patch),
        )
        // снимок сессии (M6 §8а): не запись в память и не обращение сессии — вне
        // `memory_routes`, без `touch_from_request` (`last_seen_at`, `memory_writes` не меняются)
        .route(
            "/api/v1/sessions/{id}/snapshot",
            get(snapshot::get)
                .put(snapshot::put)
                .layer(DefaultBodyLimit::max(cfg.snapshot.max_bytes)),
        )
        // итоги субагентов сессии (M8.8 §6): снимки потомков с `data.subagent`, только чтение
        .route("/api/v1/sessions/{id}/subagents", get(subagents::list))
        // посредник памяти (M9.1 §8.3): шаги сессии, расход моделей, квота агентов — служебный
        // учёт, не запись в память: вне `memory_routes`
        .route(
            "/api/v1/sessions/{id}/steps",
            get(proxy_steps::list)
                .post(proxy_steps::add)
                .layer(DefaultBodyLimit::max(proxy_steps::STEPS_BODY_MAX)),
        )
        .route(
            "/api/v1/sessions/{id}/steps/{seq}/observations/{call}",
            get(observations::get)
                .post(observations::add)
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route(
            "/api/v1/sessions/{id}/usage",
            get(proxy_steps::session_totals),
        )
        .route(
            "/api/v1/sessions/{id}/context/receipts",
            get(context_receipts::get)
                .post(context_receipts::add)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/v1/sessions/{id}/context",
            get(proxy_steps::context)
                .post(proxy_steps::context_blocks)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/api/v1/usage/models",
            get(proxy_steps::usage).post(proxy_steps::add_usage),
        )
        .route("/api/v1/usage/quota", get(proxy_steps::quota))
        .route("/api/v1/proxy/settings", get(proxy_settings::get))
        .route("/api/v1/agent-setup", get(agent_setup::setup))
        .route("/api/v1/agent-guide", get(agent_setup::guide))
        .route(
            "/api/v1/admin/agent-setup/preview",
            post(agent_setup::preview),
        )
        // клиент `zam` для установки — без аутентификации (§15.5)
        .route("/downloads/zam/{platform}", get(downloads::zam))
        .route("/api/v1/index/status", get(index::status))
        .route("/api/v1/admin/reindex", post(index::reindex))
        .route(
            "/api/v1/admin/users",
            get(admin::list_users).post(admin::create_user),
        )
        .route(
            "/api/v1/admin/users/{id}",
            patch(admin::patch_user).delete(admin::delete_user),
        )
        .route(
            "/api/v1/admin/users/{id}/tokens",
            get(admin::list_tokens).post(admin::issue_token),
        )
        .route(
            "/api/v1/admin/users/{id}/password",
            post(admin::set_password).delete(admin::clear_password),
        )
        .route(
            "/api/v1/admin/users/{id}/settings",
            get(user_settings::get_user).patch(user_settings::patch_user),
        )
        .route("/api/v1/admin/tokens/{id}", delete(admin::revoke_token))
        .route("/api/v1/admin/audit", get(admin::list_audit))
        // сводка внутренних работ по всем пользователям (M7.4 §7.6 п. 2)
        .route("/api/v1/admin/works", get(works::admin_summary))
        // настройки сервера `[works]` из WebUI администратора (M7.6 §9.9)
        .route(
            "/api/v1/admin/works/settings",
            get(works_admin::get_settings).patch(works_admin::patch_settings),
        )
        // копии из WebUI (M7 §5.6): копия в процессе сервера, список, удаление готовой копии
        .route(
            "/api/v1/admin/backups",
            get(backups::list).post(backups::start),
        )
        .route("/api/v1/admin/backups/{name}", delete(backups::remove))
        // очистка истории из WebUI (M8.2 §2.4): предпросмотр, задание и его итог
        .route("/api/v1/admin/purge", get(purge::status).post(purge::start))
        // обновление сервера (M8.9 §5.4): вид, «Проверить сейчас», «Обновить»
        .route("/api/v1/admin/update", get(update::view))
        .route("/api/v1/admin/update/check", post(update::check))
        .route("/api/v1/admin/update/apply", post(update::apply))
        .route(
            "/api/v1/admin/settings",
            get(admin::get_settings).patch(admin::patch_settings),
        )
}

// ---- разбор входных данных (общий для обработчиков) ----

pub(crate) fn parse_id(s: &str) -> Result<Id, ApiError> {
    s.parse()
        .map_err(|_| ApiError::BadRequest("некорректный идентификатор".into()))
}

/// Тело JSON (тип может заимствовать из `b`, например `&RawValue`); ошибка — 400 «некорректное
/// тело: <путь>: <сообщение serde>» (M8.10 §17.2: путь поля — `scope.include_knowledge`,
/// `items[0].id`; без «at line N column M» — по пути поле видно и так). Ошибка в корне (не тот тип
/// тела) и ошибка синтаксиса (не JSON, обрыв, лишнее после тела) — как прежде, с позицией
/// **[решение исполнителя M8.10]**: путь у них не про поле.
pub(crate) fn parse_body<'a, T: serde::Deserialize<'a>>(b: &'a Bytes) -> Result<T, ApiError> {
    let bad = |m: String| ApiError::BadRequest(format!("некорректное тело: {m}"));
    let mut de = serde_json::Deserializer::from_slice(b);
    let v = serde_path_to_error::deserialize(&mut de).map_err(|e| {
        let path = e.path().to_string();
        let inner = e.into_inner();
        if path == "." || !inner.is_data() {
            return bad(inner.to_string());
        }
        bad(format!("{path}: {}", without_position(&inner.to_string())))
    })?;
    de.end().map_err(|e| bad(e.to_string()))?;
    Ok(v)
}

/// Сообщение serde без хвоста « at line N column M».
fn without_position(msg: &str) -> &str {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match msg.rsplit_once(" at line ") {
        Some((head, tail))
            if tail
                .split_once(" column ")
                .is_some_and(|(l, c)| digits(l) && digits(c)) =>
        {
            head
        }
        _ => msg,
    }
}

/// Тело запроса с пределом размера: превышение → 413 problem+json
/// (вместо текстового отказа axum).
pub(crate) fn json_body<T: DeserializeOwned>(
    b: Result<Bytes, BytesRejection>,
) -> Result<T, ApiError> {
    match b {
        Ok(b) => parse_body(&b),
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(ApiError::PayloadTooLarge(
            "тело запроса превышает предел".into(),
        )),
        Err(e) => Err(ApiError::BadRequest(format!("некорректное тело: {e}"))),
    }
}

/// Параметры запроса; ошибка разбора → 400 problem+json. Неизвестный параметр структуры с
/// `deny_unknown_fields` — 400 «неизвестный параметр: <имя>» (M7.6 §9.3 п. 4).
pub(crate) fn query<T>(q: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    q.map(|Query(v)| v).map_err(|e| {
        let text = e.body_text();
        match unknown_param(&text) {
            Some(name) => ApiError::BadRequest(format!("неизвестный параметр: {name}")),
            None => ApiError::BadRequest(format!("некорректный запрос: {e}")),
        }
    })
}

/// Имя из ошибки serde «unknown field `<имя>`, expected …».
fn unknown_param(text: &str) -> Option<&str> {
    let rest = &text[text.find("unknown field `")? + "unknown field `".len()..];
    Some(&rest[..rest.find('`')?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct Outer {
        scope: Inner,
        #[serde(default)]
        items: Vec<Inner>,
    }

    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct Inner {
        include_knowledge: bool,
    }

    fn err(body: &str) -> String {
        match parse_body::<Outer>(&Bytes::from(body.to_string())) {
            Err(ApiError::BadRequest(m)) => m,
            other => panic!("{body}: {other:?}"),
        }
    }

    /// M8.10 §17.2: ошибка разбора тела называет путь поля (вложенное поле, элемент списка) без
    /// «at line N column M»; ошибка в корне (не тот тип тела, не JSON, лишнее после тела) — как
    /// прежде, с позицией.
    #[test]
    fn parse_body_names_field_path() {
        let m = err(r#"{"scope": {"include_knowledge": "true"}}"#);
        assert_eq!(
            m,
            "некорректное тело: scope.include_knowledge: invalid type: string \"true\", \
             expected a boolean"
        );
        let m =
            err(r#"{"scope": {"include_knowledge": true}, "items": [{"include_knowledge": 1}]}"#);
        assert!(
            m.starts_with("некорректное тело: items[0].include_knowledge: invalid type: integer"),
            "{m}"
        );
        assert!(!m.contains("line 1 column"), "{m}");
        // корень — прежний текст serde целиком
        for body in [
            "1",
            "{",
            r#"{"scope": {"include_knowledge": "#,
            r#"{"scope": {"include_knowledge": true}} x"#,
        ] {
            let before = serde_json::from_slice::<Outer>(body.as_bytes()).unwrap_err();
            assert_eq!(err(body), format!("некорректное тело: {before}"), "{body}");
        }
        let ok: Outer = parse_body(&Bytes::from_static(
            br#"{"scope": {"include_knowledge": false}}"#,
        ))
        .unwrap();
        assert!(!ok.scope.include_knowledge);
    }
}
