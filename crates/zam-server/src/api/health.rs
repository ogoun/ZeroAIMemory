//! `/health` (жив ли процесс) и `/ready` (доступна ли `system.db`); без аутентификации.
//!
//! С M7.4 (§7.6 п. 4, признак `health_components`) `/health` несёт `components: {qdrant: {mode,
//! version}, onnxruntime: {version, device}}`: версия управляемого Qdrant — из манифеста сборки
//! (`deploy/qdrant.toml`, ей же обязан отвечать процесс — иначе супервизор его не примет), внешнего
//! — его ответ при старте (`probe_external_qdrant`; недоступен — `null`), у `edge` — `null`;
//! ONNX Runtime — версия загруженной библиотеки `1.<minor>` и устройство эмбеддера (не загружены —
//! `null`).
use std::sync::OnceLock;

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use crate::app::{AppState, GIT_SHA};
use crate::config::QdrantMode;
use crate::error::ApiError;

/// Возможности сборки в `/health` (`features`) для загрузчика замера M6 (`xtask eval`, модуль
/// `caps`): у выпусков до M6 поля нет, и замер узнаёт их по версии и коммиту тега. `"m6"` —
/// сборка ветки M6; задача M6, которая вводит ключ конфигурации или возможность, добавляет сюда
/// её строку (`budget`, `snippet`, `focus`, `digest`, `hint_thresholds`, `kind_boost`,
/// `attach_weight`, `snapshot` — таблица `KEYS` в `xtask/src/eval/caps.rs`). `code_recv` — карта
/// кода принимает `refs[].recv_count` (§12а, задача 14; ключа конфигурации нет — клиент берёт
/// тот же признак из ответа `POST /code/sync`).
///
/// С задачи 19 (M6 §16 п. 19, CR-9) список — **официальный способ** для любого клиента узнать
/// возможности сервера: каждый флаг описан в `docs/api-compat.md` (раздел «Флаги `features`»;
/// тест `boot::health_features_documented` сверяет таблицу с этим списком в обе стороны). Флаг
/// не удаляется, пока жив `/api/v1`.
pub const FEATURES: &[&str] = &[
    "m6",
    "budget",
    "snippet",
    "focus",
    "digest",
    "hint_thresholds",
    "kind_boost",
    "attach_weight",
    "code_recv",
    "snapshot",
    "epochs",
    "unattributed",
    "holdout",
    "backup",
    "export",
    "import",
    "recall_timeout",
    "idempotent_nodes",
    "mcp_session_arg",
    "idea_review",
    "vault_move",
    "idea_queue_line",
    "post_tool_subject",
    "task_subtasks",
    zam_core::dialogue::FEATURE,
    zam_core::dialogue::clean::FEATURE,
    "observation_ranges",
    "entry_as_of",
    "sessions_parent",
    "space_counts",
    "backup_api",
    "entries_trash",
    "agent_text_masked",
    "works",
    "memory_check",
    "proposals",
    "usage_opened",
    "space_counts_steps",
    "audit_filters",
    "admin_works",
    "check_probes_manage",
    "health_components",
    "tidy",
    "search_m75",
    "sessions_opened",
    "recall_m75",
    "reject_secrets",
    "agent_setup_migrate",
    "snapshot_m76",
    "agent_setup_local",
    "idea_adopt_token",
    "vault_agent",
    "recall_m76",
    "strict_list_query",
    "mcp_error_meta",
    "link_space_path",
    "admin_works_settings",
    "works_result_reasons",
    "proposals_workbench",
    "proposals_explain",
    "search_terms_first",
    "agent_kimi",
    "rules_thresholds",
    "purge",
    "token_scope",
    "mcp_tool_hints",
    "preprocess",
    "fresh_context",
    "doc_import",
    "note_export",
    "agent_chat",
    "solution_trash",
    "human_assignments",
    "reflection_jobs",
    // M8.7 §3.1: `GET /sessions/{id}` — `session_tasks`, `task_stale_min`, `updated_at` у
    // `claimed_tasks`
    "session_tasks",
    // M8.7, задача 6: `POST /spaces/{space}/entries/similar` — проверка похожих без записи
    // (insight, заметки, Rules), `insights.similar_threshold`
    "entries_similar",
    // M8.8 §2.3: итог субагента — поле `data.subagent` снимка дочерней сессии (пределы,
    // маскировка), строки субагентов в «Прошлой работе», цель `s:<сессия>` у `/read`
    // (`memory_read`), `GET /sessions/{id}/subagents`
    "subagent_handoff",
    // M8.9 §4: секция `[update]` и проверка выпусков на GitHub (`zam-server update check`);
    // замер (`xtask eval`) ставит серверу с флагом `update.check = false`
    "update",
    // M8.10 §3.2: `[works] preprocess_parallel` (интерактивная полоса слотов модели, ключ
    // настроек сервера WebUI), причина `busy` справки препроцессинга, `total_slots` у проверок
    // подключения
    "preprocess_lanes",
    // M8.10 §4.2: показ по факту доставки — `POST /recall` `defer` (`post_tool`), `ack`, ответ
    // `defer_seen`
    "recall_defer_ack",
    // M8.10 §5.3: «Разобрать снова» — `POST /spaces/{space}/attachments/retry`, поле
    // `extract_partial` у `GET /nodes/{id}/attachments`
    "docs_retry",
    // M8.10 §7 п. 2: `PATCH /sessions/{id} {ended, at?}` — момент конца сессии от клиента
    "session_end_at",
    // M8.10 §7 п. 6: `POST /recall` `session_start` — поле `local_sessions {live, gone}`, живость
    // сессии по процессу агента на машине клиента
    "snapshot_local_live",
    // M8.10 §8: счётчик всех провалов прогона проверки памяти — `metrics.fail_counts`, поле
    // `fail_counts` у `GET /check/status`
    "check_fail_counts",
    // M8.10 §17.5: справка локальной модели — умолчание сервера `preprocess.default_enabled`
    // (`GET/PATCH /admin/settings`), три положения пользователя `preprocess.enabled: true | false
    // | null`, поля `enabled_source` и `server_default`
    "preprocess_server_default",
    // M8.10 §17.6г: локальные модели — список подключений `models` с моделью у каждой задачи в
    // `GET/PATCH /auth/settings` и `/admin/users/{id}/settings`, `POST /models/test {id | conn,
    // task}`, `model_id` и `model_name` у `GET /works/calls`; поля `works.model` и
    // `preprocess.model` убраны (`PATCH` — 400), прежние подключения перенесены при старте
    "local_models",
    // M9.1 §8.3: посредник памяти — `POST|GET /sessions/{id}/steps`, `POST|GET /usage/models`,
    // `GET /usage/quota`; §6.1: режимы проекта `GET /proxy/settings`,
    // `PUT /solutions/{guid}/proxy`, `hooks.proxy` у `/recall(session_start)`, умолчание
    // `proxy.default_enabled` (`/admin/settings`, `/agent-setup`)
    "memory_proxy",
    // M9.1, правила проекта §4–§5, §7.3: каталог `rules/` решения — правила проекта; запись в
    // него токену без `rules.agent_write` — 403 (импорт архива — конфликты `rules:`);
    // `POST /read` с `solution:/<путь>`; `rules.project` у `GET /index/status[?solution=]`
    "project_rules",
    // M9.2, справка локальной модели v2: профили, роли выдержек, «Внимание»/«Ещё есть»,
    // оценка достаточности и один уточняющий круг, подробная трасса и журнал
    "preprocess_v2",
    // Единая память команды: пространство team, предложения, рассмотрения и перенос вложений.
    "team_memory",
    // OCR сканов: состояние и страницы вложений, повтор неудавшихся страниц.
    "ocr",
    // Распознавание файла в новую Markdown-ревизию и управление заданиями.
    "attach_recognize",
];

/// Версии компонентов, которые узнаются один раз при старте (`AppState::components`).
#[derive(Debug, Default)]
pub struct Components {
    /// Версия внешнего Qdrant (`[qdrant] mode = "external"`); не узнана — пусто.
    qdrant_external: OnceLock<String>,
}

/// Внешний Qdrant (`[qdrant] mode = "external"`): версия — фоном, ответ `/health` её не ждёт;
/// недоступен — версии нет (`null`), строка WARN в журнале. Задача держит только
/// [`Components`], не состояние сервера: остановка её не ждёт.
pub(crate) fn probe_external_qdrant(st: &AppState) {
    let q = &st.cfg.qdrant;
    let Some(url) = q.url.clone().filter(|_| q.mode == QdrantMode::External) else {
        return;
    };
    let key = q.api_key.clone().filter(|k| !k.is_empty());
    let comps = st.components.clone();
    tokio::spawn(async move {
        if let Some(v) = crate::qdrant::external_version(&url, key.as_deref()).await {
            let _ = comps.qdrant_external.set(v);
        }
    });
}

/// `components` ответа `/health`.
fn components_json(st: &AppState) -> Value {
    let mode = st.cfg.qdrant.mode;
    let qdrant = match mode {
        QdrantMode::Managed => Some(zam_index::supervisor::QDRANT_VERSION.to_string()),
        QdrantMode::External => st.components.qdrant_external.get().cloned(),
        QdrantMode::Edge => None,
    };
    json!({
        "qdrant": {"mode": mode, "version": qdrant},
        "onnxruntime": {
            "version": zam_ml::ort_version(),
            "device": st.index.device.as_ref().map(|d| d.device.to_string()),
        },
    })
}

pub async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": st.version,
        "git": GIT_SHA,
        "features": FEATURES,
        "token_counter": zam_store::budget_counter_kind().as_str(),
        "tokenizer_id": zam_store::budget_tokenizer_id(),
        "uptime_s": st.started_at.elapsed().as_secs(),
        "components": components_json(&st),
    }))
}

pub async fn ready(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    st.system.ping().await.map_err(|e| {
        tracing::warn!(error = %e, "system.db недоступна");
        ApiError::Unavailable("system.db недоступна".into())
    })?;
    Ok(Json(json!({ "status": "ready" })))
}
