//! Чтение пачкой `POST /read` (§9.3 шаг 2, §12; задача 6 M4).
//!
//! ```text
//! POST /read {items: [{id, tier?, section?, locator?, max_tokens?, if_rev?, since_rev?, focus?,
//!                     range?}],
//!             session_id?, format?: "json"|"md", budget_tokens?}
//! ```
//!
//! - `id`: `n:<id>` (узел), `i:|c:|r:|t:|k:|q:|w:<id>` (запись журнала; `e:` тоже), голый id (узел,
//!   иначе запись) или путь `<пространство>:/<путь>` (`knowledge:/Инструменты/Bash`;
//!   `solution:/<путь>` — решение из `X-Zam-Solution`, без заголовка — `not_found`: M9.1,
//!   правила проекта §4.2, адрес `solution:/rules/<путь>`). Не больше
//!   `read.max_items` (20) элементов, пусто или больше — 422. Некорректный `tier`, нулевые
//!   `max_tokens` и `budget_tokens` — 400. Всё это проверяется до чтения;
//! - **сессия** (M8.8 §3, признак `subagent_handoff`): `s:<id>` — снимок сессии и итог
//!   субагента, итоги её субагентов ([`super::subagents`]; `s:/…` — по-прежнему путь в
//!   пространстве `s`). Элемент `kind: "session"` без `rev`, заголовок md — без ревизии; права —
//!   как у `GET /sessions/{id}/snapshot` (нет или чужая — `not_found`, проект вне области токена
//!   — `token_scope`); `section`, `since_rev`, `if_rev`, `range`, `focus` — `invalid`; выданным
//!   сессии не отмечается;
//! - **вложения** (M5 §4, задача 7): `a:<chunk_id>` — фрагмент из выдачи поиска (его документ,
//!   `locator` по умолчанию — `locator` чанка), `b:<sha256>` — вложение блоба (несколько заметок с
//!   тем же файлом — первое по дате привязки и `warnings`), `d:<id>` — документ (`attachment_id`
//!   карточки). Ищутся только в читаемых областях ([`attachment_scope`]); недоступное и
//!   несуществующее — одинаковый `not_found` без пояснений. `locator` (`page:12`, `slide:3`,
//!   `para:40`, `sheet:<лист>!A1:F40`) — текст единиц документа с этим адресом: лист — блоки,
//!   пересекающие диапазон; абзац внутри блока DOCX — этот блок; лист ищется по сырому имени
//!   (и по его маске из оглавления), в ответе имя листа замаскировано сканером секретов. Без
//!   `locator` у `b:`/`d:` и при `tier` L0/L1 — оглавление: части документа с первой строкой (до
//!   [`TOC_MAX_ENTRIES`]) и подсказка. Текст — из чанков (секреты замаскированы при нарезке);
//!   `section` и `since_rev` к вложению неприменимы (`invalid`), `if_rev: 0` — `unchanged`;
//! - **`locator` неверного формата** или у цели без документа (`n:`, запись, путь, голый id) —
//!   422 `/problems/locator-invalid` до чтения;
//! - `tier` — `L0` | `L1` | `L2` (по умолчанию). Узел: сводка, оглавление с первым предложением
//!   секций, текст. Запись журнала **[решение исполнителя]**: L0 — заголовок (у term —
//!   определение), L1 — `note_l1` тела (нет — L0), L2 — тело. `section` — путь заголовков (как в
//!   `GET /nodes`);
//! - `if_rev` равен текущей ревизии → элемент `unchanged` без текста (и без учёта показа);
//! - **`since_rev: N`** (M4.5 §7) — изменения с ревизии `N`: `N` равна текущей — `unchanged`
//!   (как `if_rev`); меньше — `diff` (унифицированный, контекст 3, как `GET /nodes/{id}/diff`,
//!   заголовки `rev N` / `rev M`) и `rev`; дифф длиннее полного текста (в токенах) или ревизии
//!   `N` уже нет — полный текст `content` с `diff_skipped: true`. У записи журнала дифф —
//!   построчно по тексту снимков ревизий (`entry_revisions`): `title`, тело и `data`
//!   каноническим JSON ([`zam_store::entry_snapshot_text`]), полный текст — тот же снимок.
//!   `N` < 1, больше текущей, вместе с `if_rev`, с `tier` кроме L2 или с `section` — 400.
//!   Отданный целиком дифф или полный текст отмечает цель выданной сессии (как полный L2);
//! - **бюджет**: `budget_tokens` (по умолчанию `read.budget_tokens` = 1500) на весь ответ,
//!   заголовки и текст. Элемент, не влезший целиком (или длиннее своего `max_tokens`),
//!   обрезается с пометкой `…ещё N токенов`; обрезается и первый элемент (хоть что-то
//!   отдаётся всегда), следующие — только заголовок и `(budget)`. В `~T tok` заголовка —
//!   размер полного текста элемента (как в карточке поиска), в последней строке и в
//!   `total_tokens` — оценка выданного;
//! - ошибка по элементу лежит в самом элементе, ответ остаётся 200: `error` —
//!   `not_found` (нет, удалён, Human по токену, Vault, чужая база вне решения, неизвестная
//!   секция), `forbidden`, `solution_access` (+ `state`, `agent_solution_id`), `token_scope`
//!   (M8.2 §1.2: проект или Knowledge вне области токена; `detail` — какой токен нужен, у
//!   проекта — `agent_solution_id`), `invalid` (папка без текста, неоднозначная секция,
//!   некорректный путь). Сбой хранилища — 500;
//! - **`session_seen`** (§6.3, решение контроллера R10/R11): сессия — `session_id` из тела
//!   или `X-Zam-Session`, лежит в базе пользователя запроса. Цель отмечается целиком
//!   (`part = WHOLE_TARGET`, ревизия выданного текста) только когда отдан **полный текст L2
//!   без `section` и без обрезки** по `max_tokens` и бюджету; секция, L0/L1, обрезанный текст,
//!   `unchanged`, `(budget)` и ошибки — не отмечаются. Вложение: текст по `locator`, отданный
//!   целиком, — ключ `blob` (sha256), часть — `locator`, ревизия 0; оглавление не отмечается.
//!   Касание сессии и отметка — одна
//!   транзакция; сбой учёта — WARN (без id сессии и текста), ответ не портится. Некорректный
//!   id сессии — 400. Учитывается только явная сессия (M6 §7.1) и её текущая эпоха (§7.2);
//! - **открытие подсказки** (M7.3 §6.6 п. 2, [`super::opened`]): узел или запись, запрошенные по
//!   токену явной сессией (текст любого уровня, секция, фокус, `unchanged`, `(budget)`; ошибка
//!   элемента — нет) после показа этой цели подсказкой `/recall` той же сессии в той же эпохе, —
//!   строка `usage_opened` в базе цели, одна на сессию и цель; сессия WebUI и вложения — нет;
//! - **«уже выдавалось»** (M6 §7.3, решение владельца 7): полный текст L2 без `section` (или
//!   часть вложения по `locator`), который сессия уже получила целиком в той же ревизии и эпохе
//!   (все ключи элемента отмечены), отдаётся **полностью**, как раньше, но с пометкой
//!   ([`REREAD_MARK`]) в конце заголовка md и `seen: true` в json — агент видит, что текст уже
//!   у него, если контекст не сжат. Пометка — до упаковки, её токены входят в бюджет;
//!   обрезанный бюджетом или `max_tokens` повтор и `(budget)` помечаются так же. Дифф
//!   `since_rev`, секции, L0/L1, `unchanged` и ошибки — без пометки. Вызов с хотя бы одной
//!   пометкой прибавляет 1 к `session_tokens.reread_calls` (той же транзакцией, что и отметка
//!   выданного): у REST и CLI — события `read`, из MCP — события `mcp_read`. Учёт выдачи (M6
//!   §8): вызов `/read` с явной сессией не из MCP — событие `read` (`calls` + 1, `tokens` —
//!   `total_tokens` ответа); из MCP — `mcp_read` (`calls` + 1, `tokens` 0: токены вызова считает
//!   инструмент событием `mcp`, итог не удваивается). Без сессии ответ
//!   прежний (эталон `read_l2_m57.json`);
//! - **явный фокус** (M6 §6, [`super::read_focus`]): `focus: "<запрос>"` (или `tier: "focus"` с
//!   ним) — оглавление, лучшие листы и пометки `[пропущено: <адрес> (<подпись>) · ~N t]`,
//!   `tier: "focus"` и `focus_parts` в json, `· фокус` в заголовке md; без текста — 400 «нужен
//!   текст focus», с `section`, `locator`, `since_rev`, `range` или другим `tier` — 400. Цель не
//!   длиннее `read.focus_min_tokens` (или листов не больше `focus_leaves`), запись журнала и
//!   фрагмент `a:` — целиком с `warnings: ["focus skipped: short"]`; листов нет или нарезка
//!   отстала — целиком с `focus skipped: not indexed`; в `session_seen` — только выданные листы
//!   (`part = chunk_id`). Без `focus` ответ прежний;
//! - **`range: "r<rev>:S-E"`** (адрес пропуска фокуса, M6 §6) — байты `[S, E)` текста L2 ревизии
//!   `rev` узла (той, по которой выдан фокус; устарела — её текст и предупреждение `range: rev7,
//!   текущая rev8`; снята сроком хранения — `not_found` «ревизия N недоступна — перечитайте с
//!   focus»); без ревизии — 400; середина символа и выход за текст — `invalid` с причиной; у
//!   записи — `invalid`, у вложения (`a:`/`b:`/`d:`) — 400 всему запросу. Права, Vault и
//!   маскирование — как у L2 (тот же текст и путь доступа): по токену `S-E` — байты
//!   **маскированного** текста ревизии (маска всей ревизии, затем срез).
//!   Листы, целиком лежащие в диапазоне текущей ревизии, отмечаются выданными сессии. `range` в
//!   json, ` › range:r<rev>:S-E` в заголовке md; не L2, с `section` или
//!   `since_rev` — 400, вне текста или не на границе символа — `invalid`, у вложения — 400;
//! - если у какого-то элемента ошибка, в ответе (md и json) заголовок
//!   `X-Zam-Read-Error: <код первой>`:
//!   клиенту не нужно разбирать Markdown, где текст заметки мог бы выглядеть как заголовок ошибки;
//! - ответ `json` (по умолчанию, как у поиска): `{items: [...], total_tokens}`; `md` —
//!   заголовок на элемент `### n:<id> <пространство>/<путь> › <секция>  rev<N> · ~<T> tok`
//!   (у записи — как карточка §9.3: `### i:<id> insight/gotcha «заголовок»  active ·
//!   hypothesis · rev2 · ~120 tok`), текст и последняя строка `~<total> tok`.
//!
//! **Секреты в выдаче агенту** (задача 5 M7.1, спецификация M7 §4.3.1, [`super::agent_view`]):
//! по токену текст узла (L0, L1, L2, `section`, фокус, `range`, дифф `since_rev`) и записи
//! журнала (заголовок, L0, L1, L2, `section`, дифф снимков) — с `‹secret›` вместо значения; маска
//! накладывается на всю ревизию **до** нарезки, смещения `range`, пропуски фокуса и их `~N` — по
//! маскированному тексту. Текст для правки (L2, `section`, `range`, фокус, L1 узла; заголовок и
//! тело записи) — вид с метками `‹secret-T-N›` (M7 §4.3.2, круги правок 3–5 задачи 6): по метке
//! запись агента в тот же объект вернёт значение. Сессии WebUI — исходник. Вложения — текст чанков (маскирован при
//! нарезке); имена файлов и пути — как есть.
//!
//! Маршрут — служебный, не в `memory_routes`: `/read` читает память и не пишет в неё, потому
//! `memory_writes` сессии не растёт (решение контроллера R12).
use axum::Extension;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use zam_core::{Id, SolutionGuid, TargetKind, TargetRef};
use zam_docs::Locator;
use zam_markdown::mask_text;
use zam_search::truncate_to_tokens;
use zam_store::{
    CHUNK_REF_LETTER, DocLookup, EntryKind, NodeKind, NodePath, SeenItem, SeenKey, SeenTarget,
    StoreError, TokenCount, WHOLE_TARGET, count_tokens, doc_chunk_heads, doc_chunk_texts,
    entry_revisions, entry_snapshot_text, get_node_by_path, mark_seen_with_tokens, node_content,
    seen_revs,
};

use super::agent_view;
use super::doc_locator::Sheets;
use super::json_body;
use super::nodes::diff_blocking;
use super::nodes::read::{Tier, l1, parse_tier, section_slice};
use super::opened::ReadTarget;
use super::read_focus::{
    FOCUS_NOT_INDEXED, FOCUS_SKIPPED, FocusCtx, FocusOut, FocusPart, FocusResult, FocusTarget,
    focus_read, leaves_within,
};
use super::scope::{
    AttachmentScope, EntryScope, Mode, NodeScope, attachment_scope, entry_scope, live, live_entry,
    node_scope, space_scope,
};
use super::search::{SOLUTION_HEADER, md_inline};
use super::sessions::{McpOrigin, RequestSession, explicit_only, seen_session};
use super::subagents::{SESSION_KIND, SESSION_REF_LETTER};
use crate::app::AppState;
use crate::auth::Principal;
use crate::error::ApiError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    items: Vec<ReadItem>,
    session_id: Option<String>,
    format: Option<String>,
    budget_tokens: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadItem {
    id: String,
    tier: Option<String>,
    section: Option<String>,
    /// Адрес части вложения (`page:12`, `sheet:Итоги!A1:F40`, …; M5 §4).
    locator: Option<Value>,
    max_tokens: Option<usize>,
    if_rev: Option<i64>,
    /// Изменения с этой ревизии (M4.5 §7).
    since_rev: Option<i64>,
    /// Явный фокус (M6 §6): текст запроса; `tier: "focus"` требует его.
    focus: Option<String>,
    /// Байты `S-E` текста L2 текущей ревизии (адрес пометки пропуска фокуса, M6 §6).
    range: Option<String>,
}

/// Ошибка элемента: код, пояснение и дополнительные поля.
struct Fail {
    code: &'static str,
    detail: Option<String>,
    extra: Vec<(&'static str, Value)>,
}

impl Fail {
    fn new(code: &'static str, detail: Option<String>) -> Fail {
        Fail {
            code,
            detail,
            extra: Vec::new(),
        }
    }
}

/// Сбой чтения элемента: ошибка самого элемента (остаётся в ответе) или сбой запроса.
enum Failure {
    Item(Fail),
    Fatal(ApiError),
}

impl From<ApiError> for Failure {
    fn from(e: ApiError) -> Self {
        match e {
            ApiError::NotFound => Failure::Item(Fail::new("not_found", None)),
            ApiError::Forbidden | ApiError::Denied(_) => {
                Failure::Item(Fail::new("forbidden", None))
            }
            ApiError::SolutionAccess { guid, state } => Failure::Item(Fail {
                code: "solution_access",
                detail: None,
                extra: vec![("state", json!(state)), ("agent_solution_id", json!(guid))],
            }),
            // область токена (M8.2 §1.2): элемент вне проектов токена — ошибка элемента с
            // пояснением, какой токен нужен, а не сбой всего чтения
            ApiError::TokenScope { detail, guid } => Failure::Item(Fail {
                code: "token_scope",
                detail: Some(detail),
                extra: guid
                    .map(|g| vec![("agent_solution_id", json!(g))])
                    .unwrap_or_default(),
            }),
            ApiError::BadRequest(m) | ApiError::Unprocessable(m) => {
                Failure::Item(Fail::new("invalid", Some(m)))
            }
            other => Failure::Fatal(other),
        }
    }
}

impl From<StoreError> for Failure {
    fn from(e: StoreError) -> Self {
        ApiError::from(e).into()
    }
}

/// Что получено по элементу.
enum Content {
    /// `if_rev` (или `since_rev`) совпал: текста нет.
    Unchanged,
    /// Текст выбранного уровня; `whole` — полный текст L2 без секции (или изменения с
    /// `since_rev`: дифф и полный текст тоже дают агенту всю текущую ревизию).
    Text {
        text: String,
        whole: bool,
        form: Form,
    },
}

/// Вид текста элемента.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Текст уровня (`text`).
    Plain,
    /// Дифф с `since_rev` (`diff`).
    Diff { since: i64 },
    /// Дифф длиннее текста или ревизии `since_rev` нет: полный текст (`content`,
    /// `diff_skipped: true`).
    Full,
}

impl Content {
    fn plain(text: String, whole: bool) -> Content {
        Content::Text {
            text,
            whole,
            form: Form::Plain,
        }
    }
}

/// Прочитанный элемент (до упаковки в бюджет).
struct Fetched {
    /// `id` как в запросе.
    raw: String,
    /// Каноническая ссылка `n:<id>` | `i:|c:|r:|t:|k:|q:|w:<id>`.
    reference: String,
    /// `node` или вид записи (`insight`, `changelog`, `release`, `term`, `task`, `question`).
    kind: &'static str,
    /// Начало заголовка: ссылка и путь узла либо вид и заголовок записи.
    head: String,
    space: String,
    path: Option<String>,
    title: Option<String>,
    status: Option<String>,
    certainty: Option<String>,
    section: Option<String>,
    tier: Tier,
    rev: i64,
    max_tokens: Option<usize>,
    /// Ключи выданного сессии (у вложения — `locator` каждой выданной единицы).
    seen: Vec<SeenKey>,
    content: Content,
    /// Токены текста, не прочитанные из базы (за пределом бюджета, M-4): входят в размер
    /// элемента, текст считается обрезанным.
    omitted: usize,
    /// Пути устаревших ссылок цели на файлы (M4.5 §6.2); пусто — поля в ответе нет.
    stale_refs: Vec<String>,
    /// Узел или запись: владелец базы, база и ссылка — устаревшие ссылки цели (одним запросом на
    /// базу) и открытие подсказки (M7 §6.6, [`super::opened`]); у вложения — нет.
    target_key: Option<(Id, zam_store::Db, TargetRef)>,
    /// Вложение: файл, документ, блоб, `locator` (M5).
    att: Option<AttMeta>,
    /// Предупреждения элемента (`b:` с несколькими вложениями).
    warnings: Vec<String>,
    /// Уже выдан этой сессии целиком в той же ревизии и эпохе (M6 §7.3, [`mark_rereads`]).
    reread: bool,
    /// Текст — явный фокус (M6 §6): `tier: "focus"`, в `seen` — выданные листы (`chunk_id`).
    focus: bool,
    /// Части фокуса по порядку (`focus_parts` в json).
    focus_parts: Vec<FocusPart>,
    /// Выданы байты `r<rev>:S-E` текста (`range`).
    range: Option<String>,
    /// В `seen` — части цели (листы фокуса или `range`): отмечаются, если текст не обрезан.
    parts_seen: bool,
    /// Токены текста, уже посчитанные (фокус — суммой частей): упаковка не токенизирует его снова.
    tokens_hint: Option<usize>,
}

/// Что выдано из документа вложения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttView {
    /// Оглавление (без `locator`, L0/L1).
    Toc,
    /// Часть по `locator`.
    Part,
    /// Документ целиком: `focus` у документа короче `read.focus_min_tokens` (M6 §6).
    Whole,
    /// Явный фокус (M6 §6).
    Focus,
}

/// Поля элемента-вложения.
struct AttMeta {
    file: String,
    attachment_id: Id,
    node_id: Id,
    blob_sha256: String,
    view: AttView,
    /// `locator` выданной части (имя листа — через сканер секретов); `None` — не часть.
    locator: Option<String>,
    /// Подпись `locator` (`стр. 12`, `лист «Итоги» A1:F40`), тоже замаскирована.
    locator_text: Option<String>,
}

/// Результат по элементу после упаковки.
enum Piece {
    Err {
        raw: String,
        fail: Fail,
    },
    Unchanged(Fetched),
    /// Не влез в бюджет: заголовок и `(budget)`.
    Budget {
        f: Fetched,
        full: usize,
    },
    Text {
        f: Fetched,
        text: String,
        full: usize,
        /// Токенов не выдано (обрезка по `max_tokens` или бюджету).
        more: usize,
        /// Отдан полный текст L2 без секции — цель выдана целиком.
        given_whole: bool,
        form: Form,
    },
}

fn tier_str(t: Tier) -> &'static str {
    match t {
        Tier::L0 => "L0",
        Tier::L1 => "L1",
        Tier::L2 => "L2",
    }
}

/// Узел, запись или документ вложения, найденные по `id` элемента.
enum Located {
    Node(NodeScope),
    Entry(EntryScope),
    /// Документ вложения и каноническая ссылка (`a:<chunk>`, `b:<sha256>`, `d:<id>`).
    Attachment(Box<AttachmentScope>, String),
    /// Сессия `s:<id>` (M8.8 §3, [`super::subagents::read_session`]): права проверяет чтение.
    Session(String),
}

fn miss() -> Failure {
    Failure::Item(Fail::new("not_found", None))
}

/// Буква ссылки на блоб вложения `b:<sha256>`.
const BLOB_REF_LETTER: &str = "b";
/// Буква ссылки на документ вложения `d:<id>` (внутренняя форма `TargetKind::Attachment`).
const DOC_REF_LETTER: &str = "d";

/// Ссылка на вложение: `a:` (фрагмент), `b:` (блоб), `d:` (документ).
fn is_doc_letter(k: &str) -> bool {
    k == CHUNK_REF_LETTER || k == BLOB_REF_LETTER || k == DOC_REF_LETTER
}

/// Ссылка на сессию `s:<id>` (M8.8): `s:/…` — путь в пространстве `s`, не сессия.
fn is_session_ref(k: &str, rest: &str) -> bool {
    k == SESSION_REF_LETTER && !rest.starts_with('/')
}

/// Префикс ссылки элемента: `n` (узел), буква записи (`i|c|r|t|k|q|p|w|e`), вложения (`a|b|d`) или
/// сессии (`s`, M8.8) и остаток; без известного префикса — `(None, raw)`.
fn split_ref(raw: &str) -> (Option<&str>, &str) {
    match raw.split_once(':') {
        Some((k, rest))
            if k == "n"
                || zam_store::is_entry_ref_letter(k)
                || is_doc_letter(k)
                || is_session_ref(k, rest) =>
        {
            (Some(k), rest)
        }
        _ => (None, raw),
    }
}

/// Фокус у цели возможен (эмбеддинг `focus` запускается заранее): узел (`n:`, путь, голый id) и
/// документ `d:`/`b:`; не запись журнала и не фрагмент `a:`.
fn focus_possible(raw: &str) -> bool {
    match split_ref(raw.trim()) {
        (Some(k), _) => k == "n" || k == BLOB_REF_LETTER || k == DOC_REF_LETTER,
        (None, _) => true,
    }
}

/// `id` элемента — ссылка на вложение (`locator` допустим только у неё).
fn is_doc_ref(raw: &str) -> bool {
    matches!(split_ref(raw.trim()), (Some(k), _) if is_doc_letter(k))
}

/// Строка из `n` hex-цифр (регистр не важен) → нижний регистр.
fn hex_lower(s: &str, n: usize) -> Option<String> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

/// Документ вложения по ссылке `letter:rest`: формат ссылки неверен, документа нет или он
/// недоступен — одинаково `not_found` (без пояснений: ответ не должен быть оракулом).
async fn resolve_doc(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    letter: &str,
    rest: &str,
) -> Result<Located, Failure> {
    let lookup = match letter {
        CHUNK_REF_LETTER => hex_lower(rest, 32).map(DocLookup::Chunk),
        BLOB_REF_LETTER => hex_lower(rest, 64).map(DocLookup::Blob),
        _ => rest.parse::<Id>().ok().map(DocLookup::Doc),
    }
    .ok_or_else(miss)?;
    let reference = match &lookup {
        DocLookup::Chunk(c) => zam_store::chunk_ref(c),
        DocLookup::Blob(s) => format!("{BLOB_REF_LETTER}:{s}"),
        DocLookup::Doc(id) => format!("{DOC_REF_LETTER}:{id}"),
    };
    match attachment_scope(st, p, headers, lookup).await {
        Ok(sc) => Ok(Located::Attachment(Box::new(sc), reference)),
        // неотличимо от несуществующего
        Err(ApiError::NotFound | ApiError::Forbidden | ApiError::SolutionAccess { .. }) => {
            Err(miss())
        }
        Err(e) => Err(e.into()),
    }
}

/// Находит узел или запись по `id` элемента с проверкой доступа (Human по токену и чужая база
/// вне решения — `not_found`).
async fn resolve(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw: &str,
) -> Result<Located, Failure> {
    let raw = raw.trim();
    if let Some((space, path)) = raw.split_once(":/")
        && !space.is_empty()
    {
        let path = NodePath::parse(path).map_err(ApiError::from)?;
        // `solution:/<путь>` (M9.1, правила проекта §4.2) — решение из `X-Zam-Solution`; без
        // заголовка или с неверным — `not_found`, как прежде
        let guid;
        let space = if space == "solution" {
            guid = headers
                .get(SOLUTION_HEADER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<SolutionGuid>().ok())
                .ok_or_else(miss)?;
            guid.as_str()
        } else {
            space
        };
        let sc = space_scope(st, p, headers, space, Mode::Read).await?;
        let node = get_node_by_path(&sc.db, sc.space.id, &path).await?;
        return Ok(Located::Node(NodeScope {
            user: sc.user,
            owner: sc.owner,
            db: sc.db,
            space: sc.space,
            node,
            role: sc.role,
        }));
    }
    let (prefix, rest) = split_ref(raw);
    if let Some(k) = prefix.filter(|k| is_doc_letter(k)) {
        return resolve_doc(st, p, headers, k, rest).await;
    }
    if prefix == Some(SESSION_REF_LETTER) {
        return Ok(Located::Session(rest.to_string()));
    }
    rest.parse::<Id>().map_err(|_| miss())?;
    match prefix {
        Some("n") => Ok(Located::Node(
            node_scope(st, p, headers, rest, Mode::Read).await?,
        )),
        Some(_) => Ok(Located::Entry(
            entry_scope(st, p, headers, rest, Mode::Read).await?,
        )),
        None => match node_scope(st, p, headers, rest, Mode::Read).await {
            Ok(sc) => Ok(Located::Node(sc)),
            Err(ApiError::NotFound) => Ok(Located::Entry(
                entry_scope(st, p, headers, rest, Mode::Read).await?,
            )),
            Err(e) => Err(e.into()),
        },
    }
}

/// Секция `section`: нет такой — `not_found` с пояснением.
fn slice<'a>(text: &'a str, section: &str) -> Result<&'a str, Failure> {
    section_slice(text, section).map_err(|e| match e {
        ApiError::NotFound => {
            Failure::Item(Fail::new("not_found", Some("секция не найдена".into())))
        }
        other => other.into(),
    })
}

async fn fetch_node(
    p: &Principal,
    sc: NodeScope,
    it: &ReadItem,
    tier: Tier,
    fx: &FocusCtx<'_>,
    focus: Option<&str>,
    limit: usize,
) -> Result<Fetched, Failure> {
    live(&sc)?;
    let node = &sc.node;
    let mut warnings = Vec::new();
    let mut focused: Option<FocusOut> = None;
    // `range`: ревизия адреса и листы, целиком лежащие в диапазоне
    let mut range_rev: Option<i64> = None;
    let mut range_leaves: Vec<String> = Vec::new();
    let section = (tier != Tier::L0)
        .then(|| {
            it.section
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();
    let content = if it.if_rev == Some(node.current_rev) || it.since_rev == Some(node.current_rev) {
        Content::Unchanged
    } else if tier == Tier::L0 {
        // L0 хранится маскированным (кроме ручного L0 папки старого импорта): маска идемпотентна
        let l0 = node.l0.as_deref().unwrap_or_default();
        Content::plain(agent_view::view(p, l0).into_owned(), false)
    } else if node.kind == NodeKind::Folder {
        return Err(ApiError::BadRequest("узел — папка: текста нет".into()).into());
    } else if let Some(since) = it.since_rev {
        check_since(since, node.current_rev)?;
        let (_, new) = node_content(&sc.db, node.id, Some(node.current_rev)).await?;
        let old = match node_content(&sc.db, node.id, Some(since)).await {
            Ok((_, t)) => Some(t),
            // ревизии `since` нет (снята сроком хранения) — полный текст
            Err(StoreError::NotFound) => None,
            Err(e) => return Err(e.into()),
        };
        // каждая ревизия — маской до диффа: маска строки диффа ≠ строка диффа масок
        let old = match old {
            Some(t) => Some(agent_view::view_owned(p, t).await?),
            None => None,
        };
        let new = agent_view::view_owned(p, new).await?;
        changes(old, new, since, node.current_rev).await?
    } else if let Some(r) = it.range.as_deref().filter(|_| section.is_none()) {
        let (rev, a, b) = parse_range(r).map_err(Failure::Fatal)?;
        if rev > node.current_rev {
            return Err(Failure::Item(Fail::new(
                "invalid",
                Some(format!(
                    "range: ревизии {rev} нет (текущая rev{})",
                    node.current_rev
                )),
            )));
        }
        let text = match node_content(&sc.db, node.id, Some(rev)).await {
            Ok((_, t)) => t,
            Err(StoreError::NotFound) => {
                return Err(Failure::Item(Fail::new(
                    "not_found",
                    Some(format!("ревизия {rev} недоступна — перечитайте с focus")),
                )));
            }
            Err(e) => return Err(e.into()),
        };
        // агенту — вид всей ревизии с метками `‹secret-T-N›` (M7 §4.3.2 п. 6), затем срез: адрес
        // выдан по этому виду, а маска куска исходника — не кусок маски
        let tag = agent_view::object_tag(&node.id, rev);
        let text = agent_view::edit_view_owned(p, tag, text).await?;
        let piece = byte_range(&text, a, b, rev)?;
        // номера действуют только у текущей ревизии (M7 §4.3.2 п. 1, круг правок 4): кусок
        // старой — метками без номеров (смещения — по нумерованному виду)
        let piece = if rev == node.current_rev {
            piece.to_string()
        } else {
            zam_secrets::restore::unnumbered(piece).into_owned()
        };
        if rev != node.current_rev {
            warnings.push(format!("range: rev{rev}, текущая rev{}", node.current_rev));
        } else {
            range_leaves = leaves_within(&sc.db, node.id, rev, &text, a, b).await?;
        }
        range_rev = Some(rev);
        Content::plain(piece, false)
    } else {
        // ровно та ревизия, что в снимке узла; агенту — нумерованный вид всей ревизии
        // (`‹secret-T-N›`: по метке запись вернёт значение, M7 §4.3.2) до секции, фокуса и L1
        // (листы нарезаны по маскированному тексту — фокус сопоставляет их с номерами)
        let (_, text) = node_content(&sc.db, node.id, Some(node.current_rev)).await?;
        let tag = agent_view::object_tag(&node.id, node.current_rev);
        let text = agent_view::edit_view_owned(p, tag, text).await?;
        let (text, whole) = match section {
            Some(s) => (slice(&text, s)?.to_string(), false),
            None => (text, true),
        };
        // фокус (M6 §6): `section` и `range` с ним отвергнуты до чтения, уровень — L2
        if let Some(q) = focus.filter(|_| whole && tier == Tier::L2) {
            // байт не больше порога — и токенов не больше (без токенизации всего текста: её
            // делает фокус по частям, и там же — точная проверка порога)
            if text.len() <= fx.min_tokens() {
                warnings.push(FOCUS_SKIPPED.to_string());
            } else {
                let t = FocusTarget::Note {
                    db: &sc.db,
                    node: node.id,
                    text: &text,
                    rev: node.current_rev,
                };
                match focus_read(fx, &t, q, limit).await? {
                    FocusResult::Focused(o) => focused = Some(o),
                    FocusResult::Short => warnings.push(FOCUS_SKIPPED.to_string()),
                    FocusResult::NotIndexed => warnings.push(FOCUS_NOT_INDEXED.to_string()),
                }
            }
        }
        match (&focused, tier) {
            (Some(o), _) => Content::plain(o.text.clone(), false),
            (None, Tier::L1) => Content::plain(l1(&text), false),
            (None, _) => Content::plain(text, whole),
        }
    };
    let reference = format!("n:{}", node.id);
    let target = TargetRef {
        kind: TargetKind::Node,
        id: node.id,
    };
    let (parts, focus_parts): (Vec<String>, Vec<FocusPart>) = match &focused {
        Some(o) => {
            warnings.extend(o.warnings.iter().cloned());
            (o.leaves.clone(), o.parts.clone())
        }
        None if range_rev.is_some() => (range_leaves, Vec::new()),
        None => (vec![WHOLE_TARGET.to_string()], Vec::new()),
    };
    Ok(Fetched {
        raw: it.id.clone(),
        head: format!("{reference} {}/{}", sc.space.name, node.path),
        reference,
        kind: "node",
        space: sc.space.name.clone(),
        path: Some(node.path.clone()),
        title: None,
        status: None,
        certainty: node.certainty.map(|c| c.as_str().to_string()),
        section: section.map(str::to_string),
        tier,
        rev: range_rev.unwrap_or(node.current_rev),
        max_tokens: it.max_tokens,
        seen: parts
            .into_iter()
            .map(|part| SeenKey {
                owner_id: sc.owner,
                target: target.into(),
                part,
            })
            .collect(),
        content,
        omitted: 0,
        stale_refs: Vec::new(),
        target_key: Some((sc.owner, sc.db.clone(), target)),
        att: None,
        warnings,
        reread: false,
        focus: focused.is_some(),
        focus_parts,
        range: range_rev.and(it.range.clone()),
        parts_seen: focused.is_some() || range_rev.is_some(),
        tokens_hint: focused.as_ref().map(|o| o.tokens),
    })
}

/// Сводка записи (L0): у термина — определение (`data.definition`, M4.5 §2.1), у прочих —
/// заголовок.
fn summary_of(e: &zam_store::Entry) -> String {
    if e.kind == EntryKind::Term
        && let Some(d) = e
            .data
            .get("definition")
            .and_then(Value::as_str)
            .filter(|d| !d.trim().is_empty())
    {
        return d.to_string();
    }
    e.title.clone()
}

async fn fetch_entry(
    p: &Principal,
    sc: EntryScope,
    it: &ReadItem,
    tier: Tier,
    focus: bool,
) -> Result<Fetched, Failure> {
    live_entry(&sc)?;
    let e = &sc.entry;
    let section = (tier != Tier::L0)
        .then(|| {
            it.section
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();
    // сводка и заголовок записи — для зрителя (агенту — маска, §4.3.1 п. 1)
    let summary = || agent_view::view(p, &summary_of(e)).into_owned();
    let content = if it.if_rev == Some(e.rev) || it.since_rev == Some(e.rev) {
        Content::Unchanged
    } else if tier == Tier::L0 {
        Content::plain(summary(), false)
    } else if let Some(since) = it.since_rev {
        check_since(since, e.rev)?;
        let revs = entry_revisions(&sc.db, e.id).await?;
        let snap = |rev: i64| {
            revs.iter()
                .find(|r| r.rev == rev)
                .map(|r| entry_snapshot_text(&r.title, &r.body, &r.data))
        };
        // снимка текущей ревизии нет (запись до M3) — по самой записи
        let new = snap(e.rev).unwrap_or_else(|| entry_snapshot_text(&e.title, &e.body, &e.data));
        // каждый снимок — маской до диффа
        let old = match snap(since) {
            Some(t) => Some(agent_view::view_owned(p, t).await?),
            None => None,
        };
        changes(old, agent_view::view_owned(p, new).await?, since, e.rev).await?
    } else {
        if it.range.is_some() {
            return Err(Failure::Item(Fail::new(
                "invalid",
                Some("range — только у заметки (адрес пропуска фокуса)".into()),
            )));
        }
        // тело целиком — видом с метками (нумерация объекта — после заголовка) до секции и L1
        let tag = agent_view::object_tag(&e.id, e.rev);
        let body = agent_view::edit_entry_body(p, &tag, &e.title, e.body.clone()).await?;
        let (text, whole) = match section {
            Some(s) => (slice(&body, s)?.to_string(), false),
            None => (body, true),
        };
        match tier {
            Tier::L1 => {
                let t = l1(&text);
                let t = if t.trim().is_empty() { summary() } else { t };
                Content::plain(t, false)
            }
            _ => Content::plain(text, whole),
        }
    };
    let title =
        agent_view::edit_view(p, &agent_view::object_tag(&e.id, e.rev), &e.title).into_owned();
    let (letter, kind) = (e.kind.ref_letter(), e.kind.as_str());
    let reference = format!("{letter}:{}", e.id);
    let target = TargetRef {
        kind: TargetKind::Entry,
        id: e.id,
    };
    let sub = match e.kind {
        EntryKind::Release => None,
        _ => e.data.get("kind").and_then(Value::as_str),
    };
    // запись журнала с фокусом — целиком (M6 §6)
    let warnings = if focus && matches!(content, Content::Text { .. }) {
        vec![FOCUS_SKIPPED.to_string()]
    } else {
        Vec::new()
    };
    let label = match sub {
        Some(k) => format!("{kind}/{}", md_inline(k)),
        None => kind.to_string(),
    };
    Ok(Fetched {
        raw: it.id.clone(),
        head: format!("{reference} {label} «{}»", md_inline(&title)),
        reference,
        kind,
        space: sc.space.name.clone(),
        path: None,
        title: Some(title),
        status: e.status.map(|s| s.as_str().to_string()),
        certainty: e.certainty.map(|c| c.as_str().to_string()),
        section: section.map(str::to_string),
        tier,
        rev: e.rev,
        max_tokens: it.max_tokens,
        seen: vec![SeenKey {
            owner_id: sc.owner,
            target: target.into(),
            part: WHOLE_TARGET.to_string(),
        }],
        content,
        omitted: 0,
        stale_refs: Vec::new(),
        target_key: Some((sc.owner, sc.db.clone(), target)),
        att: None,
        warnings,
        reread: false,
        focus: false,
        focus_parts: Vec::new(),
        range: None,
        parts_seen: false,
        tokens_hint: None,
    })
}

/// Байты `[a, b)` текста ревизии `rev`: за концом текста или на середине символа — `invalid` с
/// причиной.
fn byte_range(text: &str, a: usize, b: usize, rev: i64) -> Result<&str, Failure> {
    let bad = |why: String| Failure::Item(Fail::new("invalid", Some(why)));
    if b > text.len() {
        return Err(bad(format!(
            "range: {a}-{b} за концом текста rev{rev} ({} байт)",
            text.len()
        )));
    }
    for x in [a, b] {
        if !text.is_char_boundary(x) {
            return Err(bad(format!(
                "range: байт {x} — середина символа UTF-8 (адрес не из пометки фокуса)"
            )));
        }
    }
    Ok(&text[a..b])
}

/// `r<rev>:S-E` (можно с префиксом `range:`) → `(rev, S, E)`, `S < E`; без ревизии — 400.
fn parse_range(raw: &str) -> Result<(i64, usize, usize), ApiError> {
    let r = raw.trim();
    let r = r.strip_prefix("range:").unwrap_or(r);
    let bad = || {
        ApiError::BadRequest(
            "range: r<ревизия>:S-E — байты текста L2 этой ревизии, S < E (адрес пометки фокуса)"
                .into(),
        )
    };
    let (rev, span) = r
        .strip_prefix('r')
        .and_then(|x| x.split_once(':'))
        .ok_or_else(bad)?;
    let rev: i64 = rev.parse().map_err(|_| bad())?;
    let (a, b) = span.split_once('-').ok_or_else(bad)?;
    let (a, b): (usize, usize) = (
        a.trim().parse().map_err(|_| bad())?,
        b.trim().parse().map_err(|_| bad())?,
    );
    if a >= b || rev < 1 {
        return Err(bad());
    }
    Ok((rev, a, b))
}

/// `since_rev` больше текущей ревизии — 400 запроса (а не ошибка элемента): клиент прислал
/// ревизию, которой не было.
fn check_since(since: i64, current: i64) -> Result<(), Failure> {
    if since > current {
        return Err(Failure::Fatal(ApiError::BadRequest(format!(
            "since_rev: {since} больше текущей ревизии {current}"
        ))));
    }
    Ok(())
}

/// Изменения с ревизии `since` до `current`: дифф или (дифф длиннее текста, старой ревизии
/// нет) полный текст.
async fn changes(
    old: Option<String>,
    new: String,
    since: i64,
    current: i64,
) -> Result<Content, Failure> {
    let Some(old) = old else {
        return Ok(Content::Text {
            text: new,
            whole: true,
            form: Form::Full,
        });
    };
    let diff = diff_blocking(
        old,
        new.clone(),
        format!("rev {since}"),
        format!("rev {current}"),
    )
    .await?;
    Ok(if count_tokens(&diff) > count_tokens(&new) {
        Content::Text {
            text: new,
            whole: true,
            form: Form::Full,
        }
    } else {
        Content::Text {
            text: diff,
            whole: true,
            form: Form::Diff { since },
        }
    })
}

/// Пути устаревших ссылок на файлы прочитанных целей — одним запросом на базу (а не на элемент:
/// отложенное M-7, до 20 запросов на горячем пути MCP).
async fn fill_stale_refs(fetched: &mut [Result<Fetched, (String, Fail)>]) -> Result<(), ApiError> {
    let mut by_db: HashMap<Id, (zam_store::Db, Vec<TargetRef>)> = HashMap::new();
    for f in fetched.iter().flatten() {
        if let Some((owner, db, r)) = &f.target_key {
            by_db
                .entry(*owner)
                .or_insert_with(|| (db.clone(), Vec::new()))
                .1
                .push(*r);
        }
    }
    let mut stale: HashMap<(Id, TargetRef), Vec<String>> = HashMap::new();
    for (owner, (db, refs)) in by_db {
        for (r, paths) in zam_store::stale_refs_of(&db, &refs).await? {
            stale.insert((owner, r), paths);
        }
    }
    for f in fetched.iter_mut().flatten() {
        if let Some((owner, _, r)) = &f.target_key {
            // цель может повторяться в пачке (две секции одной заметки) — путь у каждого элемента
            f.stale_refs = stale.get(&(*owner, *r)).cloned().unwrap_or_default();
        }
    }
    Ok(())
}

/// Предел частей в оглавлении вложения: документ целиком без `locator` не выдаётся.
pub const TOC_MAX_ENTRIES: usize = 100;
/// Предел первой строки части в оглавлении, символов.
const TOC_LINE_CHARS: usize = 120;
/// Ревизия выданного вложения (у документа ревизий нет, как у его чанков).
const DOC_REV: i64 = 0;

/// `locator` элемента: нет (`null`) — `None`; строка неверного формата или не строка — 422
/// `locator-invalid`.
fn parse_locator(v: Option<&Value>) -> Result<Option<Locator>, ApiError> {
    const FORMS: &str = "page:N | slide:N | para:N | sheet:<лист>!A1:F40";
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Locator::parse(s.trim()).map(Some).map_err(|_| {
            ApiError::LocatorInvalid(format!("locator: неверный формат, нужно {FORMS}"))
        }),
        Some(_) => Err(ApiError::LocatorInvalid(format!(
            "locator — строка: {FORMS}"
        ))),
    }
}

/// Чанки документа, относящиеся к `want` (сырой адрес, [`Sheets::resolve`]): пересечение
/// адресов ([`Locator::overlaps`]) — по сырым `locator` чанков, не по маске; абзац внутри блока
/// DOCX (номера нет среди начал блоков) — блок с ближайшим меньшим началом.
fn select(heads: &[zam_store::DocChunkHead], want: &Locator) -> Vec<i64> {
    let parsed: Vec<(i64, Option<Locator>)> = heads
        .iter()
        .map(|h| {
            let l = h.locator.as_deref().and_then(|r| Locator::parse(r).ok());
            (h.ordinal, l)
        })
        .collect();
    let hit: Vec<i64> = parsed
        .iter()
        .filter(|(_, l)| l.as_ref().is_some_and(|l| l.overlaps(want)))
        .map(|(o, _)| *o)
        .collect();
    if !hit.is_empty() {
        return hit;
    }
    let Locator::Para(n) = want else {
        return hit;
    };
    let start = parsed
        .iter()
        .filter_map(|(_, l)| match l {
            Some(Locator::Para(s)) if s <= n => Some(*s),
            _ => None,
        })
        .max();
    let Some(start) = start else {
        return hit;
    };
    let block = Some(Locator::Para(start));
    parsed
        .iter()
        .filter(|(_, l)| *l == block)
        .map(|(o, _)| *o)
        .collect()
}

/// Текст выбранных чанков: подряд, путь заголовков — строкой `[путь]` при смене.
fn join_chunks(heads: &[zam_store::DocChunkHead], texts: &[(i64, String)]) -> String {
    let heading: HashMap<i64, &str> = heads
        .iter()
        .map(|h| (h.ordinal, h.heading_path.as_str()))
        .collect();
    let mut out = String::new();
    let mut last: Option<&str> = None;
    for (o, t) in texts {
        let h = heading.get(o).copied().unwrap_or("");
        if last != Some(h) {
            if !out.is_empty() {
                out.push('\n');
            }
            if !h.is_empty() {
                out.push_str(&format!("[{h}]\n"));
            }
        }
        out.push_str(t.trim());
        out.push('\n');
        last = Some(h);
    }
    out
}

/// Первая непустая строка, не длиннее [`TOC_LINE_CHARS`].
fn first_line(t: &str) -> String {
    let line = t
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() <= TOC_LINE_CHARS {
        return line.to_string();
    }
    let mut s: String = line.chars().take(TOC_LINE_CHARS).collect();
    s.push('…');
    s
}

/// Оглавление документа: части по порядку (страница, слайд, абзац-начало блока; лист — одной
/// строкой с объединённым диапазоном блоков, с секретом в имени — по номеру), первая строка части,
/// подсказка `locator`. Не больше [`TOC_MAX_ENTRIES`] частей.
async fn toc(
    db: &zam_store::Db,
    att: Id,
    heads: &[zam_store::DocChunkHead],
    sheets: &Sheets,
) -> Result<String, Failure> {
    // (адрес, первый чанк, путь заголовков)
    let mut parts: Vec<(Locator, i64, &str)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for h in heads {
        let Some(l) = h.locator.as_deref().and_then(|r| Locator::parse(r).ok()) else {
            continue;
        };
        if let Locator::Sheet { name, .. } = &l {
            if let Some(last) = parts.last_mut()
                && let Some(u) = last.0.sheet_union(&l)
            {
                last.0 = u;
                continue;
            }
            if !seen.insert(format!("sheet:{name}")) {
                continue;
            }
        } else if !seen.insert(l.render()) {
            continue;
        }
        parts.push((l, h.ordinal, h.heading_path.as_str()));
    }
    let shown = parts.len().min(TOC_MAX_ENTRIES);
    let ordinals = parts[..shown].iter().map(|p| p.1).collect();
    let firsts: HashMap<i64, String> = doc_chunk_texts(db, att, ordinals, Some(TOC_LINE_CHARS * 4))
        .await?
        .into_iter()
        .collect();
    let mut out = format!(
        "Оглавление: {} частей (locator — первая строка)\n",
        parts.len()
    );
    for (l, o, heading) in &parts[..shown] {
        let line = firsts.get(o).map(|t| first_line(t)).unwrap_or_default();
        let head = if heading.is_empty() {
            String::new()
        } else {
            format!("[{}] ", first_line(heading))
        };
        out.push_str(&format!("- {} — {head}{line}\n", sheets.shown(l).0));
    }
    if parts.len() > shown {
        out.push_str(&format!("…ещё {} частей\n", parts.len() - shown));
    }
    if let Some((l, _, _)) = parts.first() {
        out.push_str(&format!(
            "Часть документа: тот же id и locator из списка (например, \"{}\").\n",
            sheets.shown(l).0
        ));
    }
    Ok(out)
}

/// Начало выбранных чанков, которое читается из базы: накопленный `token_count` до `limit`
/// (первый чанк — всегда, чанк, переходящий предел, — тоже: упаковка обрежет его по токенам) и
/// сколько токенов не прочитано (раунд правок 1 задачи 7 M5, M-4: лист на 60 000 строк не
/// поднимается в память целиком ради бюджета в 1500 токенов).
fn within_budget(
    heads: &[zam_store::DocChunkHead],
    ordinals: &[i64],
    limit: usize,
) -> (Vec<i64>, usize) {
    let tokens: HashMap<i64, usize> = heads
        .iter()
        .map(|h| (h.ordinal, usize::try_from(h.token_count).unwrap_or(0)))
        .collect();
    let mut taken = Vec::new();
    let (mut sum, mut omitted) = (0usize, 0usize);
    for o in ordinals {
        let t = tokens.get(o).copied().unwrap_or(0);
        if taken.is_empty() || sum < limit {
            taken.push(*o);
            sum += t;
        } else {
            omitted += t;
        }
    }
    (taken, omitted)
}

/// Вложение: текст по `locator` (явному или фрагмента `a:`), фокус `d:`/`b:` (M6 §6; короткий
/// документ — целиком) либо оглавление; текст читается не дальше `limit` токенов
/// ([`within_budget`]). Фрагмент `a:` с фокусом — целиком (он и есть единица).
#[allow(clippy::too_many_arguments)]
async fn fetch_attachment(
    sc: AttachmentScope,
    reference: String,
    it: &ReadItem,
    tier: Tier,
    locator: Option<Locator>,
    limit: usize,
    fx: &FocusCtx<'_>,
    focus: Option<&str>,
) -> Result<Fetched, Failure> {
    let section = it.section.as_deref().is_some_and(|s| !s.trim().is_empty());
    if section || it.since_rev.is_some() {
        return Err(Failure::Item(Fail::new(
            "invalid",
            Some("section и since_rev к вложению неприменимы: часть документа — locator".into()),
        )));
    }
    let doc = &sc.doc;
    // фрагмент `a:` без locator — его часть; L0/L1 — оглавление
    let want = locator.or_else(|| {
        (tier == Tier::L2)
            .then(|| {
                doc.chunk_locator
                    .as_deref()
                    .and_then(|r| Locator::parse(r).ok())
            })
            .flatten()
    });
    let mut parts: Vec<String> = Vec::new();
    let mut omitted = 0usize;
    let mut shown: Option<(String, String)> = None;
    let mut view = AttView::Part;
    let mut fwarn: Vec<String> = Vec::new();
    let mut fparts: Vec<FocusPart> = Vec::new();
    let mut focus_tokens: Option<usize> = None;
    let chunk_ref = reference.starts_with(&format!("{CHUNK_REF_LETTER}:"));
    let content = if it.if_rev == Some(DOC_REV) {
        Content::Unchanged
    } else {
        let heads = doc_chunk_heads(&sc.db, doc.id).await?;
        if heads.is_empty() {
            return Err(Failure::Item(Fail::new(
                "not_found",
                Some(format!(
                    "текст документа не извлечён ({})",
                    doc.extract_state.as_str()
                )),
            )));
        }
        let sheets = Sheets::of(heads.iter().filter_map(|h| h.locator.as_deref()));
        match &want {
            None => match focus.filter(|_| !chunk_ref) {
                None => {
                    view = AttView::Toc;
                    Content::plain(toc(&sc.db, doc.id, &heads, &sheets).await?, false)
                }
                Some(q) => {
                    let total: usize = heads
                        .iter()
                        .map(|h| usize::try_from(h.token_count).unwrap_or(0))
                        .sum();
                    let out = if total <= fx.min_tokens() {
                        FocusResult::Short
                    } else {
                        let t = FocusTarget::Doc {
                            db: &sc.db,
                            att: doc.id,
                            sheets: &sheets,
                        };
                        focus_read(fx, &t, q, limit).await?
                    };
                    match out {
                        FocusResult::Focused(o) => {
                            view = AttView::Focus;
                            fwarn = o.warnings;
                            parts = o.leaves;
                            fparts = o.parts;
                            focus_tokens = Some(o.tokens);
                            Content::plain(o.text, false)
                        }
                        other => {
                            // короткий документ — целиком, как часть по `locator`
                            view = AttView::Whole;
                            fwarn.push(
                                match other {
                                    FocusResult::NotIndexed => FOCUS_NOT_INDEXED,
                                    _ => FOCUS_SKIPPED,
                                }
                                .to_string(),
                            );
                            let all: Vec<i64> = heads.iter().map(|h| h.ordinal).collect();
                            let (ordinals, rest) = within_budget(&heads, &all, limit);
                            omitted = rest;
                            let chosen: HashSet<i64> = ordinals.iter().copied().collect();
                            let mut uniq: HashSet<&str> = HashSet::new();
                            for h in heads.iter().filter(|h| chosen.contains(&h.ordinal)) {
                                if let Some(l) = &h.locator
                                    && uniq.insert(l)
                                {
                                    parts.push(l.clone());
                                }
                            }
                            let texts = doc_chunk_texts(&sc.db, doc.id, ordinals, None).await?;
                            Content::plain(join_chunks(&heads, &texts), true)
                        }
                    }
                }
            },
            Some(w) => {
                let raw = sheets.resolve(w);
                let ordinals = raw.as_ref().map(|r| select(&heads, r)).unwrap_or_default();
                let show = match &raw {
                    Some(r) => sheets.shown(r),
                    None => (mask_text(&w.render()), mask_text(&w.label())),
                };
                if ordinals.is_empty() {
                    return Err(Failure::Item(Fail::new(
                        "not_found",
                        Some(format!(
                            "в документе нет части {}: оглавление — без locator",
                            show.0
                        )),
                    )));
                }
                shown = Some(show);
                let (ordinals, rest) = within_budget(&heads, &ordinals, limit);
                omitted = rest;
                // выдаются единицы целиком: в сессии — `locator` каждой (как у карточек поиска)
                let chosen: HashSet<i64> = ordinals.iter().copied().collect();
                let mut uniq: HashSet<&str> = HashSet::new();
                for h in heads.iter().filter(|h| chosen.contains(&h.ordinal)) {
                    if let Some(l) = &h.locator
                        && uniq.insert(l)
                    {
                        parts.push(l.clone());
                    }
                }
                let texts = doc_chunk_texts(&sc.db, doc.id, ordinals, None).await?;
                Content::plain(join_chunks(&heads, &texts), true)
            }
        }
    };
    // `unchanged` (текста нет) — адрес как в запросе
    let shown = shown.or_else(|| {
        want.as_ref()
            .map(|w| (mask_text(&w.render()), mask_text(&w.label())))
    });
    if chunk_ref && focus.is_some() && matches!(content, Content::Text { .. }) {
        fwarn.push(FOCUS_SKIPPED.to_string());
    }
    let mut warnings = Vec::new();
    if sc.others > 0 {
        warnings.push(format!(
            "блоб привязан ещё в {} местах ({} всего): выбрано первое по дате — {}/{}",
            sc.others,
            sc.others + 1,
            sc.space.name,
            doc.path
        ));
    }
    warnings.extend(fwarn);
    // выдан фокус — листы документа (`chunk_id`), иначе — `locator` единиц
    let focus_view = view == AttView::Focus;
    Ok(Fetched {
        raw: it.id.clone(),
        head: format!(
            "{reference} {}/{} › {}",
            sc.space.name,
            doc.path,
            md_inline(&doc.filename)
        ),
        reference,
        kind: "attachment",
        space: sc.space.name.clone(),
        path: Some(doc.path.clone()),
        title: None,
        status: None,
        certainty: None,
        section: None,
        tier,
        rev: DOC_REV,
        max_tokens: it.max_tokens,
        seen: parts
            .into_iter()
            .map(|part| SeenKey {
                owner_id: sc.owner,
                target: SeenTarget::Blob(doc.blob_sha256.clone()),
                part,
            })
            .collect(),
        content,
        omitted,
        stale_refs: Vec::new(),
        target_key: None,
        att: Some(AttMeta {
            file: doc.filename.clone(),
            attachment_id: doc.id,
            node_id: doc.node_id,
            blob_sha256: doc.blob_sha256.clone(),
            view,
            locator: shown.as_ref().map(|s| s.0.clone()),
            locator_text: shown.map(|s| s.1),
        }),
        warnings,
        reread: false,
        tokens_hint: focus_tokens,
        focus: focus_view,
        focus_parts: fparts,
        range: None,
        parts_seen: focus_view,
    })
}

#[allow(clippy::too_many_arguments)]
async fn fetch(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    it: &ReadItem,
    tier: Tier,
    locator: Option<Locator>,
    budget: usize,
    fx: &FocusCtx<'_>,
    focus: Option<&str>,
) -> Result<Fetched, Failure> {
    // больше бюджета пачки (и `max_tokens` элемента) выдано не будет — дальше не читается;
    // фокус укладывает в него листы и пометки (без заголовка элемента)
    let limit = it.max_tokens.unwrap_or(budget).min(budget);
    let focus_limit = limit.saturating_sub(FOCUS_HEADER_RESERVE).max(1);
    match resolve(st, p, headers, &it.id).await? {
        Located::Node(sc) => fetch_node(p, sc, it, tier, fx, focus, focus_limit).await,
        Located::Entry(sc) => fetch_entry(p, sc, it, tier, focus.is_some()).await,
        Located::Attachment(sc, reference) => {
            if it.range.is_some() {
                return Err(Failure::Item(Fail::new(
                    "invalid",
                    Some("range к вложению неприменим: часть документа — locator".into()),
                )));
            }
            let l = if focus.is_some() { focus_limit } else { limit };
            fetch_attachment(*sc, reference, it, tier, locator, l, fx, focus).await
        }
        Located::Session(id) => fetch_session(st, p, headers, it, tier, focus.is_some(), &id).await,
    }
}

/// Пояснение ошибки `invalid` у сессии с `section`, `since_rev`, `if_rev`, `range` или `focus`.
const SESSION_PARTS_INVALID: &str =
    "у сессии нет ревизий и частей: section, since_rev, if_rev, range и focus неприменимы";

/// Сессия `s:<id>` (M8.8 §3, [`super::subagents`]): текст без ревизий и частей — `section`,
/// `since_rev`, `if_rev`, `range` и `focus` к ней неприменимы (`invalid`); уровень вывод не
/// меняет; выданным сессии и открытием подсказки не отмечается.
async fn fetch_session(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    it: &ReadItem,
    tier: Tier,
    focus: bool,
    id: &str,
) -> Result<Fetched, Failure> {
    let section = it.section.as_deref().is_some_and(|s| !s.trim().is_empty());
    if section || it.since_rev.is_some() || it.if_rev.is_some() || it.range.is_some() || focus {
        return Err(Failure::Item(Fail::new(
            "invalid",
            Some(SESSION_PARTS_INVALID.into()),
        )));
    }
    let doc = super::subagents::read_session(st, p, headers, id).await?;
    Ok(Fetched {
        raw: it.id.clone(),
        reference: doc.reference,
        kind: SESSION_KIND,
        head: doc.head,
        space: doc.space,
        path: None,
        title: None,
        status: None,
        certainty: None,
        section: None,
        tier,
        rev: 0,
        max_tokens: it.max_tokens,
        seen: Vec::new(),
        content: Content::plain(doc.text, false),
        omitted: 0,
        stale_refs: Vec::new(),
        target_key: None,
        att: None,
        warnings: Vec::new(),
        reread: false,
        focus: false,
        focus_parts: Vec::new(),
        range: None,
        parts_seen: false,
        tokens_hint: None,
    })
}

/// Заголовок элемента md: `### <начало>[ › секция]  [статус · ]rev<N> · <хвост>`.
fn header(f: &Fetched, tail: &str) -> String {
    let mut line = format!("### {}", f.head);
    if let Some(s) = &f.section {
        line.push_str(" › ");
        line.push_str(s);
    }
    if let Some(r) = &f.range {
        line.push_str(" › range:");
        line.push_str(r.trim().strip_prefix("range:").unwrap_or(r.trim()));
    }
    // вложение: подпись части, «оглавление», «весь документ» или «фокус»; ревизий у документа нет
    if let Some(a) = &f.att {
        line.push_str(" · ");
        line.push_str(match a.view {
            AttView::Part => a.locator_text.as_deref().unwrap_or("оглавление"),
            AttView::Toc => "оглавление",
            AttView::Whole => "весь документ",
            AttView::Focus => FOCUS_MARK,
        });
    }
    let mut parts: Vec<String> = [&f.status, &f.certainty]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    // у сессии (M8.8) ревизий нет
    if f.att.is_none() && f.kind != SESSION_KIND {
        parts.push(format!("rev{}", f.rev));
        if f.focus {
            parts.push(FOCUS_MARK.to_string());
        }
    }
    parts.push(tail.to_string());
    if f.reread {
        parts.push(REREAD_MARK.to_string());
    }
    line.push_str(&format!("  {}", parts.join(" · ")));
    line
}

/// Резерв токенов заголовка элемента и пометок md при укладке фокуса в бюджет.
const FOCUS_HEADER_RESERVE: usize = 40;

/// `tier` явного фокуса (M6 §6): требует `focus`, без него — 400.
const FOCUS_TIER: &str = "focus";

/// Пометка заголовка элемента с явным фокусом (M6 §6): `… rev3 · фокус · ~420 tok`.
const FOCUS_MARK: &str = "фокус";

/// Пометка заголовка повторной выдачи (M6 §7.3): `… · ~120 tok · уже выдавалось в этой сессии`.
pub const REREAD_MARK: &str = "уже выдавалось в этой сессии";

/// Событие `session_tokens` вызова `/read` REST и CLI (M6 §8: вызов, токены ответа и повторная
/// выдача `reread_calls`).
pub const READ_TOKEN_EVENT: &str = "read";
/// Событие `session_tokens` чтений `/read` из MCP (ревью 8b): вызов и `reread_calls`, токенов 0
/// (их считает событие `mcp` инструмента).
pub const MCP_READ_TOKEN_EVENT: &str = "mcp_read";

/// Элемент — полный текст, который повтором можно отдать с пометкой: L2 без секции (или часть
/// вложения по `locator`), не дифф `since_rev`; есть ключи выданного.
fn rereadable(f: &Fetched) -> bool {
    !f.seen.is_empty()
        && matches!(
            f.content,
            Content::Text { whole: true, form, .. } if !matches!(form, Form::Diff { .. })
        )
}

/// Помечает элементы, выданные сессии целиком в той же ревизии и текущей эпохе (§7.3): все
/// ключи элемента отмечены с ревизией не меньше текущей. Сбой чтения — WARN, без пометок.
async fn mark_rereads(s: &RequestSession, fetched: &mut [Result<Fetched, (String, Fail)>]) {
    let keys: Vec<SeenKey> = fetched
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|f| rereadable(f))
        .flat_map(|f| f.seen.iter().cloned())
        .collect();
    if keys.is_empty() {
        return;
    }
    let revs = match seen_revs(&s.db, &s.touch.id, s.touch.epoch, &keys).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "чтение: выданное сессии не прочитано, без пометок");
            return;
        }
    };
    for f in fetched.iter_mut().filter_map(|r| r.as_mut().ok()) {
        if rereadable(f) {
            f.reread = f
                .seen
                .iter()
                .all(|k| revs.get(k).is_some_and(|&r| r >= f.rev));
        }
    }
}

fn err_line(raw: &str, fail: &Fail) -> String {
    format!("### {}  error: {}", md_inline(raw), fail.code)
}

/// Заголовок ответа: `error` первого элемента с ошибкой (нет заголовка — ошибок нет).
pub const ERROR_HEADER: &str = "x-zam-read-error";

/// Строка вместо текста элемента, не влезшего в бюджет.
const BUDGET_LINE: &str = "(budget)";

fn marker(more: usize) -> String {
    format!("…ещё {more} токенов")
}

/// Минимальная цена элемента в ответе: заголовок (и `(budget)` у элемента с текстом).
fn floor_cost(r: &Result<Fetched, (String, Fail)>) -> usize {
    match r {
        Err((raw, fail)) => count_tokens(&err_line(raw, fail)),
        Ok(f) => match &f.content {
            Content::Unchanged => count_tokens(&header(f, "unchanged")),
            Content::Text { text, .. } => {
                let full = f.tokens_hint.unwrap_or_else(|| count_tokens(text)) + f.omitted;
                count_tokens(&header(f, &format!("~{full} tok"))) + count_tokens(BUDGET_LINE)
            }
        },
    }
}

/// Упаковка прочитанных элементов в бюджет; возвращает куски и оценку выданных токенов.
///
/// Каждому следующему элементу заранее оставлено место под его заголовок (и `(budget)`), поэтому
/// ответ укладывается в бюджет, если бюджета хватает на заголовки; первый элемент обрезается, но
/// отдаётся всегда.
fn pack(fetched: Vec<Result<Fetched, (String, Fail)>>, budget: usize) -> (Vec<Piece>, usize) {
    // suffix[i] — минимальная цена элементов после i-го
    let floors: Vec<usize> = fetched.iter().map(floor_cost).collect();
    let mut suffix = vec![0usize; floors.len() + 1];
    for i in (0..floors.len()).rev() {
        suffix[i] = suffix[i + 1] + floors[i];
    }
    let mut exhausted = false;
    let mut total = 0usize;
    let mut out = Vec::with_capacity(fetched.len());
    for (i, r) in fetched.into_iter().enumerate() {
        let f = match r {
            Err((raw, fail)) => {
                total += count_tokens(&err_line(&raw, &fail));
                out.push(Piece::Err { raw, fail });
                continue;
            }
            Ok(f) => f,
        };
        let (text, form) = match &f.content {
            Content::Unchanged => {
                total += count_tokens(&header(&f, "unchanged"));
                out.push(Piece::Unchanged(f));
                continue;
            }
            Content::Text { text, form, .. } => (text.clone(), *form),
        };
        let whole = matches!(f.content, Content::Text { whole: true, .. });
        let full = f.tokens_hint.unwrap_or_else(|| count_tokens(&text)) + f.omitted;
        let hc = count_tokens(&header(&f, &format!("~{full} tok")));
        if exhausted {
            total += hc + count_tokens(BUDGET_LINE);
            out.push(Piece::Budget { f, full });
            continue;
        }
        let mut kept: &str = &text;
        // часть текста не прочитана (бюджет) — элемент уже обрезан
        let mut cut = f.omitted > 0;
        if let Some(m) = f.max_tokens.map(zam_store::budget_cap)
            && full > m
        {
            kept = truncate_to_tokens(kept, m, &count_tokens);
            cut = true;
        }
        let have = if cut { count_tokens(kept) } else { full };
        let allowed = budget
            .saturating_sub(total + suffix[i + 1])
            .saturating_sub(hc);
        if have > allowed {
            let room = allowed.saturating_sub(count_tokens(&marker(full)));
            kept = truncate_to_tokens(kept, room, &count_tokens);
            cut = true;
            exhausted = true;
        }
        let delivered = if cut { count_tokens(kept) } else { full };
        let more = full.saturating_sub(delivered);
        total += hc + delivered;
        if cut {
            total += count_tokens(&marker(more));
        }
        out.push(Piece::Text {
            text: kept.to_string(),
            full,
            more,
            given_whole: whole && !cut,
            form,
            f,
        });
    }
    (out, total)
}

fn item_json(piece: &Piece) -> Value {
    let mut o = Map::new();
    let base = |f: &Fetched, o: &mut Map<String, Value>| {
        o.insert("id".into(), json!(f.raw));
        o.insert("ref".into(), json!(f.reference));
        o.insert("kind".into(), json!(f.kind));
        o.insert("space".into(), json!(f.space));
        if let Some(p) = &f.path {
            o.insert("path".into(), json!(p));
        }
        if let Some(t) = &f.title {
            o.insert("title".into(), json!(t));
        }
        if let Some(s) = &f.status {
            o.insert("status".into(), json!(s));
        }
        if let Some(c) = &f.certainty {
            o.insert("certainty".into(), json!(c));
        }
        if let Some(s) = &f.section {
            o.insert("section".into(), json!(s));
        }
        let tier = if f.focus { "focus" } else { tier_str(f.tier) };
        o.insert("tier".into(), json!(tier));
        if let Some(r) = &f.range {
            o.insert("range".into(), json!(r));
        }
        if !f.focus_parts.is_empty() {
            let p: Vec<Value> = f.focus_parts.iter().map(FocusPart::json).collect();
            o.insert("focus_parts".into(), Value::Array(p));
        }
        if f.kind != SESSION_KIND {
            o.insert("rev".into(), json!(f.rev));
        }
        if !f.stale_refs.is_empty() {
            o.insert("stale_refs".into(), json!(f.stale_refs));
        }
        if let Some(a) = &f.att {
            o.insert("file".into(), json!(a.file));
            o.insert("attachment_id".into(), json!(a.attachment_id));
            o.insert("node_id".into(), json!(a.node_id));
            o.insert("blob_sha256".into(), json!(a.blob_sha256));
            match (a.view, &a.locator, &a.locator_text) {
                (AttView::Part, Some(l), Some(t)) => {
                    o.insert("locator".into(), json!(l));
                    o.insert("locator_text".into(), json!(t));
                }
                (AttView::Part | AttView::Toc, _, _) => {
                    o.insert("toc".into(), json!(true));
                }
                // документ целиком или фокус: части — в тексте
                (AttView::Whole | AttView::Focus, _, _) => {}
            }
        }
        if !f.warnings.is_empty() {
            o.insert("warnings".into(), json!(f.warnings));
        }
        if f.reread {
            o.insert("seen".into(), json!(true));
        }
    };
    match piece {
        Piece::Err { raw, fail } => {
            o.insert("id".into(), json!(raw));
            o.insert("error".into(), json!(fail.code));
            if let Some(d) = &fail.detail {
                o.insert("detail".into(), json!(d));
            }
            for (k, v) in &fail.extra {
                o.insert((*k).into(), v.clone());
            }
        }
        Piece::Unchanged(f) => {
            base(f, &mut o);
            o.insert("unchanged".into(), json!(true));
        }
        Piece::Budget { f, full } => {
            base(f, &mut o);
            o.insert("tokens".into(), json!(full));
            o.insert("budget".into(), json!(true));
        }
        Piece::Text {
            f,
            text,
            full,
            more,
            form,
            ..
        } => {
            base(f, &mut o);
            o.insert("tokens".into(), json!(full));
            match form {
                Form::Plain => {
                    o.insert("text".into(), json!(text));
                }
                Form::Diff { since } => {
                    o.insert("since_rev".into(), json!(since));
                    o.insert("diff".into(), json!(text));
                }
                Form::Full => {
                    o.insert("content".into(), json!(text));
                    o.insert("diff_skipped".into(), json!(true));
                }
            }
            if *more > 0 {
                o.insert("truncated".into(), json!(true));
                o.insert("more_tokens".into(), json!(more));
            }
        }
    }
    Value::Object(o)
}

fn push_block(out: &mut String, line: &str) {
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
    }
}

/// Строка `(возможно устарело: изменился <путь>)` под заголовком элемента (M4.5 §6.2) и
/// предупреждения элемента (`(warning: …)`).
fn push_stale(out: &mut String, f: &Fetched) {
    if let Some(s) = super::search::stale_line(&f.stale_refs) {
        push_block(out, &format!("({s})"));
    }
    for w in &f.warnings {
        push_block(out, &format!("(warning: {})", md_inline(w)));
    }
}

fn render_md(pieces: &[Piece], total: usize) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Err { raw, fail } => {
                push_block(&mut out, &err_line(raw, fail));
                if let Some(d) = &fail.detail {
                    push_block(&mut out, &format!("({})", md_inline(d)));
                }
            }
            Piece::Unchanged(f) => {
                push_block(&mut out, &header(f, "unchanged"));
                push_stale(&mut out, f);
            }
            Piece::Budget { f, full } => {
                push_block(&mut out, &header(f, &format!("~{full} tok")));
                push_stale(&mut out, f);
                push_block(&mut out, BUDGET_LINE);
            }
            Piece::Text {
                f,
                text,
                full,
                more,
                form,
                ..
            } => {
                push_block(&mut out, &header(f, &format!("~{full} tok")));
                push_stale(&mut out, f);
                match form {
                    Form::Plain => {}
                    Form::Diff { since } => {
                        push_block(&mut out, &format!("(изменения с rev{since}, дифф)"));
                    }
                    Form::Full => push_block(&mut out, "(дифф длиннее текста — полный текст)"),
                }
                if !text.is_empty() {
                    push_block(&mut out, text);
                }
                if *more > 0 {
                    push_block(&mut out, &marker(*more));
                }
            }
        }
        out.push('\n');
    }
    out.push_str(&format!("~{total} tok\n"));
    out
}

/// `POST /read`.
pub async fn read(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    origin: Option<Extension<McpOrigin>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let req: ReadRequest = json_body(body)?;
    let md = match req.format.as_deref().unwrap_or("json") {
        "json" => false,
        "md" => true,
        _ => return Err(ApiError::BadRequest("format: json или md".into())),
    };
    let max_items = st.cfg.read.max_items;
    if req.items.is_empty() || req.items.len() > max_items {
        return Err(ApiError::Unprocessable(format!(
            "items: от 1 до {max_items} элементов"
        )));
    }
    let budget = req.budget_tokens.unwrap_or(st.cfg.read.budget_tokens);
    if budget == 0 {
        return Err(ApiError::BadRequest("budget_tokens: больше 0".into()));
    }
    let mut tiers = Vec::with_capacity(req.items.len());
    let mut locators = Vec::with_capacity(req.items.len());
    let mut focuses: Vec<Option<String>> = Vec::with_capacity(req.items.len());
    for it in &req.items {
        let locator = parse_locator(it.locator.as_ref())?;
        if locator.is_some() && !is_doc_ref(&it.id) {
            return Err(ApiError::LocatorInvalid(
                "locator — только у вложений: a:<фрагмент>, b:<sha256>, d:<документ>".into(),
            ));
        }
        locators.push(locator.clone());
        if it.max_tokens == Some(0) {
            return Err(ApiError::BadRequest("max_tokens: больше 0".into()));
        }
        // явный фокус (M6 §6): `tier: "focus"` или поле `focus`; уровень — L2
        let tier_focus = it
            .tier
            .as_deref()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case(FOCUS_TIER));
        let focus = it.focus.as_deref().map(str::trim);
        if tier_focus || focus.is_some() {
            if focus.is_none_or(str::is_empty) {
                return Err(ApiError::BadRequest("focus: нужен текст focus".into()));
            }
            if it.tier.is_some() && !tier_focus {
                return Err(ApiError::BadRequest(
                    "focus: только без tier или с tier focus".into(),
                ));
            }
            let section = it.section.as_deref().is_some_and(|s| !s.trim().is_empty());
            if section || locator.is_some() || it.since_rev.is_some() || it.range.is_some() {
                return Err(ApiError::BadRequest(
                    "focus несовместим с section, locator, since_rev и range".into(),
                ));
            }
        }
        if let Some(r) = &it.range {
            parse_range(r)?;
            if is_doc_ref(&it.id) {
                return Err(ApiError::BadRequest(
                    "range — только у заметки: часть документа — locator".into(),
                ));
            }
            let section = it.section.as_deref().is_some_and(|s| !s.trim().is_empty());
            let l2 = it
                .tier
                .as_deref()
                .is_none_or(|t| t.trim().eq_ignore_ascii_case("L2"));
            if section || it.since_rev.is_some() || !l2 {
                return Err(ApiError::BadRequest(
                    "range: только L2, без section и since_rev".into(),
                ));
            }
        }
        focuses.push(focus.map(str::to_string));
        let tier = if tier_focus {
            Tier::L2
        } else {
            parse_tier(it.tier.as_deref())?
        };
        if let Some(since) = it.since_rev {
            if since < 1 {
                return Err(ApiError::BadRequest("since_rev: от 1".into()));
            }
            let section = it.section.as_deref().is_some_and(|s| !s.trim().is_empty());
            if it.if_rev.is_some() || tier != Tier::L2 || section {
                return Err(ApiError::BadRequest(
                    "since_rev: только полный текст L2, без if_rev и section".into(),
                ));
            }
        }
        tiers.push(tier);
    }
    // сессия: некорректный id — 400; сбой её базы чтение не валит (WARN)
    let session = match seen_session(
        &st,
        &p,
        &headers,
        origin.as_deref(),
        req.session_id.as_deref(),
    )
    .await
    {
        // неявная сессия MCP (M6 §7.1) — без отметок выданного
        Ok(s) => explicit_only(s),
        // некорректный id — 400, несуществующий пользователь (`X-Zam-User`) — 404
        Err(e @ (ApiError::BadRequest(_) | ApiError::NotFound)) => return Err(e),
        Err(e) => {
            tracing::warn!(error = %e, "чтение: база сессии недоступна, показ не записан");
            None
        }
    };

    // срок фокуса — один на вызов; эмбеддинги различных `focus` — сразу, параллельно чтению, и
    // только у целей, где фокус возможен (не запись журнала и не фрагмент `a:`)
    let fx = FocusCtx::new(
        &st,
        req.items
            .iter()
            .zip(&focuses)
            .filter(|(it, _)| focus_possible(&it.id))
            .filter_map(|(_, f)| f.as_deref()),
    );
    // цели вызова — конкурентно (чтение, фокус); порядок ответа — порядок запроса
    let jobs = req.items.iter().zip(tiers).zip(locators).zip(&focuses).map(
        |(((it, tier), locator), focus)| {
            let (st, p, headers, fx) = (&st, &p, &headers, &fx);
            async move {
                let r = fetch(
                    st,
                    p,
                    headers,
                    it,
                    tier,
                    locator,
                    budget,
                    fx,
                    focus.as_deref(),
                )
                .await;
                (it.id.clone(), r)
            }
        },
    );
    let mut fetched = Vec::with_capacity(req.items.len());
    for (id, r) in futures_util::future::join_all(jobs).await {
        fetched.push(match r {
            Ok(f) => Ok(f),
            Err(Failure::Item(fail)) => Err((id, fail)),
            Err(Failure::Fatal(e)) => return Err(e),
        });
    }
    drop(fx);
    fill_stale_refs(&mut fetched).await?;
    // повторная выдача (§7.3) — до упаковки: пометка входит в бюджет
    if let Some(s) = &session {
        mark_rereads(s, &mut fetched).await;
    }
    // упаковка суммами частей — против `budget_cap` (M6 §4.2: без модели — с запасом оценки)
    let (pieces, total) = pack(fetched, zam_store::budget_cap(budget));

    if let Some(s) = &session {
        let given: Vec<SeenItem> = pieces
            .iter()
            .filter_map(|p| match p {
                // целиком — цель; фокус без обрезки — его листы (M6 §6)
                Piece::Text {
                    f,
                    given_whole,
                    more,
                    ..
                } if *given_whole || (f.parts_seen && *more == 0) => {
                    Some(f.seen.iter().map(|k| SeenItem {
                        key: k.clone(),
                        rev: f.rev,
                    }))
                }
                _ => None,
            })
            .flatten()
            .collect();
        let reread = pieces
            .iter()
            .any(|p| matches!(p, Piece::Text { f, .. } | Piece::Budget { f, .. } if f.reread));
        // учёт выданного (M6 §8): REST и CLI — событие `read` (вызов и токены ответа); из MCP
        // токены считает инструмент событием `mcp`, сюда — строка `mcp_read` (вызов чтения и
        // пометка повтора, токенов 0 — итог не удваивается; ревью 8b, решение контролёра): доля
        // «уже выдавалось» MCP — к чтениям MCP, а не ко всем вызовам MCP
        let counts = vec![if s.via_mcp {
            TokenCount {
                event: MCP_READ_TOKEN_EVENT.into(),
                calls: 1,
                tokens: 0,
                reread_calls: u64::from(reread),
            }
        } else {
            TokenCount {
                event: READ_TOKEN_EVENT.into(),
                calls: 1,
                tokens: total as u64,
                reread_calls: u64::from(reread),
            }
        }];
        if let Err(e) = mark_seen_with_tokens(&s.db, &s.touch, &given, &counts).await {
            tracing::warn!(error = %e, "чтение: отметка выданного сессии не выполнена");
        }
        // открытие подсказки (M7 §6.6 п. 2): цель прочитана — любой уровень, секция, фокус,
        // `unchanged` и не влезшая в бюджет (агент её запросил); ошибка элемента — нет
        let read: Vec<ReadTarget> = pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Text { f, .. } | Piece::Budget { f, .. } | Piece::Unchanged(f) => {
                    f.target_key.as_ref()
                }
                Piece::Err { .. } => None,
            })
            .map(|(owner, db, target)| ReadTarget {
                owner: *owner,
                db: db.clone(),
                target: *target,
            })
            .collect();
        super::opened::record(&p, s, read).await;
    }

    // код `error` первого элемента с ошибкой — для клиентов, которым md не разобрать
    let first_error = pieces.iter().find_map(|p| match p {
        Piece::Err { fail, .. } => Some(fail.code),
        _ => None,
    });
    let mut r = if md {
        let mut r = render_md(&pieces, total).into_response();
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/markdown; charset=utf-8"),
        );
        r
    } else {
        axum::Json(json!({
            "items": pieces.iter().map(item_json).collect::<Vec<_>>(),
            "total_tokens": total,
        }))
        .into_response()
    };
    if let Some(code) = first_error {
        r.headers_mut()
            .insert(ERROR_HEADER, HeaderValue::from_static(code));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Буквы ссылок записи в `id` элемента: `i|c|r|e` и с M4.5 `t` (term), `k` (task),
    /// `q` (question); неизвестный префикс — путь или голый id.
    #[test]
    fn entry_ref_letters() {
        for p in ["n", "i", "c", "r", "e", "t", "k", "q"] {
            let raw = format!("{p}:01ABC");
            assert_eq!(split_ref(&raw), (Some(p), "01ABC"), "{p}");
        }
        for p in ["a", "b", "d"] {
            let raw = format!("{p}:01ABC");
            assert_eq!(split_ref(&raw), (Some(p), "01ABC"), "{p}");
            assert!(is_doc_ref(&raw), "{p}");
        }
        assert!(!is_doc_ref("n:01ABC") && !is_doc_ref("knowledge:/a"));
        assert_eq!(split_ref("x:01ABC"), (None, "x:01ABC"));
        assert_eq!(split_ref("01ABC"), (None, "01ABC"));
        // сессия (M8.8): `s:<id>`; `s:/…` — путь в пространстве `s`
        assert_eq!(split_ref("s:abc:1"), (Some("s"), "abc:1"));
        assert_eq!(split_ref("s:/a/b"), (None, "s:/a/b"));
        assert!(!is_doc_ref("s:abc") && !focus_possible("s:abc"));
        for k in EntryKind::ALL {
            assert!(zam_store::is_entry_ref_letter(k.ref_letter()));
            assert_eq!(EntryKind::from_ref_letter(k.ref_letter()), Some(k));
        }
        assert_eq!(EntryKind::Term.ref_letter(), "t");
        assert_eq!(EntryKind::Task.ref_letter(), "k");
        assert_eq!(EntryKind::Question.ref_letter(), "q");
    }
}
