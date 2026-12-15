//! Инструменты MCP (§13.1): определения (имена, описания до 300 символов, схемы аргументов) и
//! вызов маршрутов REST через [`Rest`] (решение контроллера R12 — без обхода слоёв).
//!
//! - **Ответ** — компактный Markdown; `format: "json"` — JSON ответа REST в тексте (без
//!   дубля в `structuredContent`). Последняя строка любого ответа, в том числе ошибки, — `~N tok`
//!   (счётчик чанкера; у `memory_read` в Markdown — итог самого `/read`).
//! - **Ошибки сервиса** — результат `isError: true` с текстом problem (`title`, `detail`) и
//!   подсказкой: 409 — текущая ревизия, дифф (у заметок) и что перечитать; 428 — какую ревизию
//!   передать; 409 `possible-duplicate` — кандидаты и выбор (append, supersede, force).
//!   Неизвестный инструмент — ошибка JSON-RPC (`invalid_params`), неверные аргументы —
//!   `isError: true`. У каждого результата `isError: true` — `_meta: {"zeroaimemory/problem":
//!   {status, type, code?}}` (M7.6 §9.3 п. 5, CR-25, признак `mcp_error_meta`; [`ProblemMeta`]):
//!   у ответа REST — его статус, `type` problem и `code` расширения, у отказа инструмента — его
//!   статус и `about:blank`, у неверных аргументов — 400, у сбоя — 500; текст ошибки прежний.
//! - **Пространство по умолчанию** (`memory_tree`, `memory_write`, `memory_log`,
//!   `memory_vault`) **[решение исполнителя]** — решение из `X-Zam-Solution`, без него —
//!   `knowledge`. Префикс пространства в `path` у `memory_tree` и `memory_write` — по правилу CLI
//!   ([`zam_core::space::split_space`], M6.6 §8): `rules:`, `rules:/a`, `knowledge:a`, `human:`,
//!   `solution:` (решение из `X-Zam-Solution`), GUID решения; `space` дерева и префикс
//!   расходятся — ошибка аргумента.
//! - **Ссылки** `i:|c:|r:|t:|k:|q:|w:|e:<id>` (как в карточках поиска) принимаются везде, где REST
//!   ждёт id записи; в `memory_link` они приводятся к `e:<id>` маршрута `/edges`, а ответ называет
//!   концы так, как их передал агент (M6.6 §8).
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use axum::http::{HeaderName, Method, StatusCode, header};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, MetaObject, Tool, ToolAnnotations};
use serde_json::{Map, Value, json};
use zam_store::count_tokens;

use super::{Reply, Rest};
use crate::works::rules::RuleScope;

/// Предел диффа конфликта ревизии в тексте ошибки, символов.
const DIFF_MAX_CHARS: usize = 4000;
/// Что делать с отчётом, который не прошёл через MCP по размеру или сроку.
pub const REPORT_CLI_HINT: &str = "Большой отчёт — используйте `zam report <файл.md>`: \
                                   картинки рядом с файлом, загрузка потоком без base64.";

/// Имена инструментов (§13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolName {
    Search,
    Read,
    CachePut,
    Tree,
    Write,
    Log,
    UpdateEntry,
    Link,
    Recall,
    Vault,
    Code,
}

impl ToolName {
    pub const ALL: [ToolName; 11] = [
        ToolName::Search,
        ToolName::Read,
        ToolName::CachePut,
        ToolName::Tree,
        ToolName::Write,
        ToolName::Log,
        ToolName::UpdateEntry,
        ToolName::Link,
        ToolName::Recall,
        ToolName::Vault,
        ToolName::Code,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ToolName::Search => "memory_search",
            ToolName::Read => "memory_read",
            ToolName::CachePut => "memory_cache_put",
            ToolName::Tree => "memory_tree",
            ToolName::Write => "memory_write",
            ToolName::Log => "memory_log",
            ToolName::UpdateEntry => "memory_update_entry",
            ToolName::Link => "memory_link",
            ToolName::Recall => "memory_recall",
            ToolName::Vault => "memory_vault",
            ToolName::Code => "memory_code",
        }
    }

    pub fn parse(s: &str) -> Option<ToolName> {
        ToolName::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn description(self) -> &'static str {
        match self {
            ToolName::Search => {
                "Поиск (Knowledge, Rules, решение): [cache] и карточки id, путь › секция, [балл] \
                 rN · ax|th|hyp · дата UTC · Nt; (выдавалось) — было в сессии, (…, в выжимке) — \
                 текст в [cache]; вложение a:<id>. filters: kinds (+term, task, question, \
                 attachment), file, decided_by. Далее memory_read, длинное — focus."
            }
            ToolName::Read => {
                "Чтение до 20 целей: n:|i:|c:|r:|t:|k:|q:|w:<id>, <пространство>:/<путь>, \
                 s:<сессия>; вложение a:<id>|b:<sha256> с locator page:N|sheet:Лист!A1:F40. tier, \
                 section, max_tokens, if_rev, since_rev. Длинное — focus, один на пачку; \
                 [пропущено: адрес] — дочитать range. «уже выдавалось» — текст у тебя."
            }
            ToolName::CachePut => {
                "Сохранить выжимку ответа на запрос (до 600 токенов) с источниками [{id, rev?, \
                 section?}]: следующий поиск того же запроса получит её первой. promote {as: \
                 note|insight, path?, kind?} — сразу превратить в заметку или insight."
            }
            ToolName::Tree => {
                "Дерево узлов пространства с L0: space — knowledge, rules, team или GUID решения (по \
                 умолчанию решение из X-Zam-Solution, иначе knowledge), path — поддерево, можно \
                 с префиксом пространства (rules:/a), depth 1–5."
            }
            ToolName::Write => {
                "Заметка по пути [<пространство>:/]<путь>: без base_rev — создать (content), с \
                 base_rev — заменить content или ops к секциям; 409 с диффом — перечитать и \
                 повторить. Файлы — refs: [пути] во frontmatter. rules:/<путь> с candidate \
                 {reason} — кандидат в Rules (решает человек)."
            }
            ToolName::Log => {
                "Запись журнала: kind changelog|release, insight (data.kind, triggers, scope, \
                 certainty), term, task, idea, question (поля data — в схеме); refs.files — \
                 файлы. report — отчёт, неизменяем: images [{name, data base64}], большой — zam \
                 report. work — итог работы (без title). Дубль insight — 409: force."
            }
            ToolName::UpdateEntry => {
                "Правка записи: action supersede|retract|revisit|certify|append|status|triggers \
                 — с ревизией rev; без rev: feedback|claim|release|answer|propose|decide|review. \
                 certify — certainty, reason; feedback — value; вопрос: answer (by обязателен), \
                 status obsolete; review — разбор идеи (outcome, summary)."
            }
            ToolName::Link => {
                "Связь графа: src, type, dst (n:<id>, i:<id>, [[пространство:путь]]; dst также \
                 [[Имя]] — в пространстве src) — создать явную связь; type contradicts — запись \
                 возражает axiom/theorem dst; remove: <edge_id> — удалить связь."
            }
            ToolName::Recall => {
                "Подсказки памяти: session_start — дайджест, prompt — к запросу (deep — \
                 препроцессинг), post_tool — к ошибке (error, tool); повторы отсекаются. Пакеты: \
                 recovery — после сжатия, brief — под задачу task, idea_review — разбор идей \
                 (limit), work — внутренняя работа (kind; итог — memory_log kind=work)."
            }
            ToolName::Vault => {
                "Vault: list — без значений (name — поиск); get — по name или id v:<id> (раскрытие \
                 — в аудит); set — создать или обновить name = value; rename — new_name; delete; \
                 move — to. host и environment — окружение: purpose, address, limits. scope: \
                 global (личный) или solution (X-Zam-Solution)."
            }
            ToolName::Code => {
                "Карта кода решения, перед правкой незнакомого кода: map — ключевые файлы и \
                 символы с сигнатурами в бюджете (focus — пути, имена, текст задачи); symbol — \
                 карточка по имени или путь#qual: определение, кто ссылается, знания; refs — кто \
                 ссылается; impact — что затронет правка. Тела кода не хранятся."
            }
        }
    }

    /// Только чтение памяти (подсказка клиенту; `memory_recall` пишет лишь учёт показов и захват
    /// внутренней работы `event=work` — служебное состояние очереди, а не память; захват — только
    /// токеном `rw`, M7.3 §6 «Общее», решение координатора 52).
    fn read_only(self) -> bool {
        matches!(
            self,
            ToolName::Search | ToolName::Read | ToolName::Tree | ToolName::Recall | ToolName::Code
        )
    }

    /// Пишущий инструмент может безвозвратно менять или удалять записанное (`destructiveHint`
    /// MCP; у читающих смысла не имеет — `false`). В памяти почти ничего не теряется: у заметки
    /// `memory_write` — ревизии, откат и корзина; записи журналов `memory_update_entry`
    /// замещаются, отзываются и меняют статус с ревизией, а не удаляются; `memory_log` и
    /// `memory_cache_put` только добавляют; связь `memory_link` (`remove`) создаётся заново.
    /// Безвозвратен только `memory_vault`: `set` заменяет значение секрета, `delete` удаляет его
    /// (M8.3, признак `mcp_tool_hints`; **[решение координатора M8.3]** — замер: `codex exec` с
    /// `approval_policy = "never"` отклонял статус задачи через `memory_update_entry`, лишний ход).
    /// Codex без явной настройки спрашивает подтверждение у пишущего инструмента, если он
    /// `destructiveHint` или `openWorldHint` (по умолчанию в MCP оба `true`); у `codex exec` это
    /// отказ «MCP tool call requires approval» — записи через MCP не доходили до сервера.
    fn destructive(self) -> bool {
        matches!(self, ToolName::Vault)
    }

    fn schema(self) -> Value {
        let fmt = json!({"type": "string", "enum": ["md", "json"],
                         "description": "md (по умолчанию) или json"});
        let (props, required): (Value, &[&str]) = match self {
            ToolName::Search => (
                json!({
                    "query": {"type": "string", "description": "запрос, до 512 символов"},
                    "mode": {"type": "string", "enum": ["brief", "chunks", "notes"]},
                    "scope": scope_schema(),
                    "filters": filters_schema(),
                    "top_k": {"type": "integer", "minimum": 1, "maximum": 100},
                    "budget_tokens": {"type": "integer", "minimum": 1},
                    "expand": {"type": "string", "enum": ["none", "section", "neighbors", "graph"]},
                    "rerank": {"type": "string", "enum": ["off", "on"]},
                    "include_history": {"type": "boolean", "description":
                        "true — и замещённые, отозванные, закрытые записи (история); по умолчанию — только действующие"},
                    "skip_seen": {"type": "boolean", "description":
                        "true — выданное в сессии без фрагмента (seen); по умолчанию фрагмент и (выдавалось)"},
                    "session_id": session_id(),
                    "format": fmt,
                }),
                &["query"],
            ),
            ToolName::Read => (
                json!({
                    "items": {"type": "array", "minItems": 1, "maxItems": 20, "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string", "description":
                                "s:<сессия> — снимок сессии и итоги её субагентов (без rev и section)"},
                            "tier": {"type": "string", "enum": ["L0", "L1", "L2", "focus"]},
                            "focus": {"type": "string", "description":
                                "запрос, один и тот же текст на пачку: оглавление, ближайшие листы, [пропущено: адрес · ~N t]"},
                            "range": {"type": "string",
                                      "description": "r<rev>:S-E — байты ревизии (адрес [пропущено])"},
                            "section": {"type": "string", "description": "путь заголовков «A > B»"},
                            "max_tokens": {"type": "integer", "minimum": 1},
                            "if_rev": {"type": "integer"},
                            "since_rev": {"type": "integer", "minimum": 1,
                                          "description": "дифф с этой ревизии"},
                            "locator": {"type": "string",
                                        "description": "часть вложения: page:N | slide:N | para:N | sheet:Лист!A1:F40 (sheet:#N!A1:F40 — по номеру); без locator — оглавление"},
                        },
                        "required": ["id"],
                    }},
                    "budget_tokens": {"type": "integer", "minimum": 1},
                    "session_id": session_id(),
                    "format": fmt,
                }),
                &["items"],
            ),
            ToolName::CachePut => (
                json!({
                    "query": {"type": "string"},
                    "summary": {"type": "string", "description": "выжимка, до 600 токенов"},
                    "sources": {"type": "array", "minItems": 1, "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "rev": {"type": "integer"},
                            "section": {"type": "string"},
                        },
                        "required": ["id"],
                    }},
                    "promote": {"type": "object", "properties": {
                        "as": {"type": "string", "enum": ["note", "insight"]},
                        "path": {"type": "string"},
                        "kind": {"type": "string"},
                    }, "required": ["as"]},
                    "scope": {"type": "object", "description": "как у memory_search"},
                    "filters": {"type": "object", "description": "как у memory_search"},
                    "include_history": {"type": "boolean", "description":
                        "как у memory_search: выжимка запроса с историей (замещённые, отозванные, закрытые)"},
                    "format": fmt,
                }),
                &["query", "summary", "sources"],
            ),
            ToolName::Tree => (
                json!({
                    "space": {"type": "string"},
                    "path": {"type": "string", "description":
                        "поддерево; префикс пространства — rules:/a, knowledge:a, solution:, <GUID>: (с space не расходится)"},
                    "depth": {"type": "integer", "minimum": 1, "maximum": 5},
                    "format": fmt,
                }),
                &[],
            ),
            ToolName::Write => (
                json!({
                    "path": {"type": "string", "description":
                        "[<пространство>:/]<путь>: rules, knowledge, human, team, solution или GUID решения"},
                    "content": {"type": "string"},
                    "ops": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "op": {"type": "string", "enum": ["replace_section",
                                "append_to_section", "insert_after_heading", "append", "prepend"]},
                            "section": {"type": "string"},
                            "content": {"type": "string"},
                        },
                        "required": ["op", "content"],
                    }},
                    "base_rev": {"type": "integer"},
                    "message": {"type": "string"},
                    "l0": {"type": "string"},
                    "idempotency_key": {"type": "string", "description":
                        "повтор с тем же ключом не пишет второй раз (сбой связи); другое тело — 422"},
                    // отказ при секрете (M7.5 §8.9 п. 5): REST то же поле
                    "reject_secrets": {"type": "boolean", "description":
                        "true — текст с секретом не записывается (422 со списком «вид, строка»): перенос чужих текстов"},
                    // кандидат в Rules (M7.3 §6.7 п. 2, решение координатора 52) и в правила
                    // проекта (M9.1, правила проекта §8.6): цель `scope`
                    "candidate": {"type": "object", "description": CANDIDATE_DESCRIPTION,
                        "properties": {
                            "reason": {"type": "string"},
                            "basis": {"type": "array", "items": {"type": "string"}},
                            "scope": {"type": "string", "enum": ["all", "project"]},
                        },
                        "required": ["reason"]},
                    "format": fmt,
                }),
                &["path"],
            ),
            ToolName::Log => (
                json!({
                    "kind": {"type": "string", "enum": ["changelog", "insight", "release", "term", "task", "idea", "question", "report", "work"]},
                    "title": {"type": "string", "description": "обязателен у всех видов, кроме work"},
                    "body": {"type": "string"},
                    "data": log_data_schema(),
                    "images": {"type": "array", "description": "report: файлы по ссылкам тела ![…](figs/a.png); name — путь из ссылки, data — base64",
                        "items": {"type": "object", "properties": {
                            "name": {"type": "string"}, "data": {"type": "string"}},
                            "required": ["name", "data"]}},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "certainty": {"type": "string", "enum": ["axiom", "theorem", "hypothesis"]},
                    "triggers": {"type": "array", "items": trigger_schema()},
                    "links": {"type": "array", "items": {"type": "object"}},
                    "refs": {"type": "object", "description": "ссылки на файлы {files: [{path, symbol?, hash?, symbol_hash?, commit?}]}, path от корня решения. Для changelog входят в changes flush"},
                    "scope": {"type": "string", "enum": ["solution", "global", "team"]},
                    "share_reason": {"type": "string", "description":
                        "scope=team: почему знание полезно команде, 20–2000 символов; запись остаётся и в своих Knowledge"},
                    "space": {"type": "string"},
                    "force": {"type": "boolean"},
                    "message": {"type": "string"},
                    "idempotency_key": {"type": "string"},
                    "session_id": session_id(),
                    "format": fmt,
                }),
                // у итога работы заголовка нет (решение координатора 71): `title` прочих видов
                // проверяет обработчик
                &["kind"],
            ),
            ToolName::UpdateEntry => (
                json!({
                    "id": {"type": "string"},
                    "rev": {"type": "integer",
                        "description": "ревизия записи; не нужна у feedback, claim, release, answer, propose, decide, review"},
                    "action": {"type": "string", "enum": ["supersede", "retract", "revisit",
                        "certify", "append", "feedback", "status", "triggers", "claim", "release",
                        "answer", "propose", "decide", "review", "share"]},
                    "status": {"type": "string", "description": "задача: open, in_progress, blocked, done, dropped"},
                    "next_step": {"type": ["string", "null"]},
                    "blocked_by": {"type": ["string", "null"]},
                    "ttl_min": {"type": "integer", "minimum": 1, "maximum": 1440},
                    "agent": {"type": "string"},
                    "option": {"type": "string", "description": "answer: ключ варианта (option, text или оба; text — свободный ответ); у вопроса-предложения идеи обязателен: accept (начать), defer (отложить, с horizon), decline (отказаться); у «вернуть» — reopen|decline"},
                    "text": {"type": "string", "description": "answer: текст ответа; propose: почему идея подходит сейчас (до 2000 символов), у идеи с пометкой «задача снята» обязателен — почему её пора вернуть"},
                    "channel": {"type": "string", "enum": ["chat", "cli"],
                        "description": "answer, decide: где человек ответил (по умолчанию chat)"},
                    "by": {"type": "string", "enum": ["human", "agent"],
                        "description": "answer, decide: обязателен — human: слова человека (axiom), agent: решение агента (hypothesis; у идеи — только decline своей); append идеи: human — слова человека, возвращённая идея снова на разбор"},
                    "decision": {"type": "string", "enum": ["accept", "defer", "decline", "reopen"],
                        "description": "decide: решение человека по идее w: (by обязателен; без ответа «начать» не начинай); accept создаёт задачу k:, reopen — с reason"},
                    "horizon": {"type": "string", "description": "decide defer и answer defer вопроса-предложения: «не раньше» YYYY-MM-DD (UTC, позже сегодня; по умолчанию +30 дней)"},
                    "space": {"type": "string", "description": "propose, decide accept: пространство будущей задачи — GUID решения или knowledge; по умолчанию — решение запроса; review — только пространство идеи"},
                    // разбор идеи агентом (M6.5 §5): поля и пределы проверяет REST
                    "outcome": {"type": "string", "enum": ["plan", "return", "decline", "done"],
                        "description": "review: plan — в план (задача k:), return — на доработку (missing), decline — отклонить (причина — в summary), done — уже сделано (в basis — ссылка на сделанное)"},
                    "summary": {"type": "string", "description": format!(
                        "review: разбор для человека, Markdown не короче ideas.review_min_chars \
                         ({}) и до {} символов — что просит идея, что уже есть в плане, ТЗ и \
                         сделанном (ссылки), решение и почему",
                        zam_store::REVIEW_MIN_CHARS_DEFAULT, zam_store::REVIEW_SUMMARY_MAX_CHARS)},
                    "missing": {"type": "string", "description": format!(
                        "review return (обязательно): что дописать — короткий список вопросов \
                         человеку, до {} символов",
                        zam_store::REVIEW_MISSING_MAX_CHARS)},
                    "basis": {"type": "array", "items": {"type": "string"},
                        "description": "review: на что опирался — k:, n:, i:, c:, r:, w:, file:<путь от корня решения>, commit:<sha>; у done — хотя бы одна ссылка на сделанное (c:, r:, commit:, k: задачи done)"},
                    "similar": {"type": "array", "items": {"type": "string"},
                        "description": "review: похожие идеи w:<id>, в том числе отклонённые"},
                    "task": {"type": "object",
                        "description": "review plan: новая задача {title (по умолчанию — заголовок идеи), body — план шагов, priority} или {id: k:<id>} уже открытой задачи плана",
                        "properties": {
                            "id": {"type": "string",
                                   "description": "k:<id> открытой задачи плана — без новой задачи"},
                            "title": {"type": "string"},
                            "body": {"type": "string",
                                     "description": "план шагов; сервер добавит строку «Идея: w:<id>»"},
                            "priority": {"type": "string", "enum": ["low", "normal", "high"],
                                         "description": "по умолчанию — приоритет идеи"},
                        }},
                    "idempotency_key": {"type": "string", "description":
                        "review: повтор с тем же ключом после сбоя связи не пишет второй раз (ключ — на один разбор)"},
                    "title": {"type": "string"},
                    "body": {"type": "string", "description": "supersede — тело; append — дописать; review — в task.body"},
                    "data": {"type": "object"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "triggers": {"type": "array", "items": trigger_schema(), "description":
                        "supersede и triggers: набор целиком [{type: file_glob|command_regex|error_regex|keyword, pattern, tools?}]; [] — снять все"},
                    "links": {"type": "array", "items": {"type": "object"}},
                    "refs": {"type": "object", "description": "supersede и append: новый набор ссылок на файлы {files: [...]}"},
                    "certainty": {"type": ["string", "null"],
                        "enum": ["axiom", "theorem", "hypothesis", null]},
                    "reason": {"type": "string"},
                    "value": {"type": "string", "enum": ["useful", "useless"]},
                    "message": {"type": "string"},
                    "format": fmt,
                }),
                &["id", "action"],
            ),
            ToolName::Link => (
                json!({
                    "src": {"type": "string"},
                    "type": {"type": "string", "description": "links_to, relates_to, depends_on, \
                        part_of, caused_by, fixes, derived_from, mentions, contradicts"},
                    "dst": {"type": "string"},
                    "remove": {"type": "string", "description": "id связи"},
                    "format": fmt,
                }),
                &[],
            ),
            ToolName::Recall => (
                json!({
                    "event": {"type": "string", "enum": ["session_start", "prompt", "post_tool", "recovery", "brief", "idea_review", "work"]},
                    "kind": {"type": "string",
                        // виды ночи: схема MCP 11 без новых значений (M7.7 §13.4 — объяснение
                        // агент берёт пакетом без `kind`)
                        "enum": zam_store::works::WorkKind::NIGHTLY.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                        "description": "work: вид работы (по умолчанию любой); пакет захватывает работу для сессии, токен rw"},
                    "limit": {"type": "integer", "minimum": 1,
                        "maximum": crate::api::recall::IDEA_REVIEW_LIMIT_MAX,
                        "description": format!("idea_review: идей в пакете (по умолчанию {})",
                                               crate::api::recall::IDEA_REVIEW_LIMIT)},
                    "prompt": {"type": "string"},
                    "task": {"type": "string",
                        "description": "brief: задача субагента, до 2000 символов"},
                    "error": {"type": "string"},
                    "tool": {"type": "string"},
                    "session_id": session_id(),
                    "budget_tokens": {"type": "integer", "minimum": 1},
                    "source": {"type": "string", "description":
                        "session_start: startup|resume|clear|compact|fork; compact и resume — пакет восстановления"},
                    "agent_block_version": {"type": "integer", "minimum": 0, "description":
                        "версия блока инструкции агента; старее сервера — напоминание в дайджесте"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "description":
                        "срок сбора, мс (до recall.max_timeout_ms; по умолчанию: хук — recall.timeout_ms, явный вызов — recall.max_timeout_ms)"},
                    "deep": {"type": "boolean", "description":
                        "prompt: справка локального препроцессинга (точные выдержки), если он включён у пользователя"},
                    "format": fmt,
                }),
                &["event"],
            ),
            ToolName::Vault => (
                json!({
                    "action": {"type": "string",
                        "enum": ["get", "set", "list", "delete", "rename", "move"]},
                    "name": {"type": "string"},
                    "id": {"type": "string", "description": "id записи или v:<id>"},
                    "value": {"type": "string"},
                    "new_name": {"type": "string", "description": "rename: новое имя"},
                    "to": {"type": "string", "description":
                        "move: куда — knowledge (global), solution или GUID решения"},
                    "type": {"type": "string", "description":
                        "set: тип записи (password по умолчанию; host, environment — окружение, \
                         value необязателен)"},
                    "purpose": {"type": "string", "description": "set: назначение, до 500"},
                    "address": {"type": "string", "description": "set: адрес, до 500"},
                    "limits": {"type": "string", "description": "set: ограничения, до 1000"},
                    "notes": {"type": "string", "description": "set: заметки, до 2000"},
                    "scope": {"type": "string", "description":
                        "global, solution или GUID решения (у move — откуда)"},
                    "format": fmt,
                }),
                &["action"],
            ),
            ToolName::Code => (
                json!({
                    "action": {"type": "string", "enum": ["map", "symbol", "refs", "impact"]},
                    "query": {"type": "string",
                        "description": "symbol, refs: имя, qual или адрес путь#qual"},
                    "path": {"type": "string", "description":
                        "map — область (поддерево), symbol и refs — файл символа, impact — путь без хэшей символов (все знания о нём)"},
                    "focus": {"type": "object", "description": "map: файлы и имена задачи",
                        "properties": {
                            "paths": {"type": "array", "items": {"type": "string"}},
                            "idents": {"type": "array", "items": {"type": "string"}},
                            "text": {"type": "string", "description": "текст задачи, до 2000 символов"},
                        }},
                    "budget_tokens": {"type": "integer", "minimum": 1, "maximum": 20000,
                        "description": "map: бюджет карты (по умолчанию code.map_tokens)"},
                    "files": {"type": "array", "description":
                        "impact: изменённые файлы; symbols — qual и body_hash рабочей копии (без них — знания о пути)",
                        "items": {"type": "object", "properties": {
                            "path": {"type": "string"},
                            "symbols": {"type": "array", "items": {"type": "object",
                                "properties": {"qual": {"type": "string"},
                                               "body_hash": {"type": "string"}},
                                "required": ["qual", "body_hash"]}},
                        }, "required": ["path"]}},
                    "format": fmt,
                }),
                &["action"],
            ),
        };
        json!({"type": "object", "properties": props, "required": required})
    }
}

/// Схема `memory_log.data` (M6.6 §8, замечание 31): общее описание — перечень полей по видам
/// (до 300 символов), поля, которые агент узнавал только по 422, — подсвойства с типами;
/// `additionalProperties` открыт — поля прочих видов проходят, проверяет их REST. Подробности
/// `origin` идеи — в протоколе (раздел «Идеи»).
fn log_data_schema() -> Value {
    use crate::api::entries::VERSION_MAX_CHARS;
    use crate::api::insights::{DECISION_OPTIONS_MAX, EXPERIMENT_RESULTS};
    json!({"type": "object", "description":
    "insight: kind и подполя ниже; term: definition (до 300), aliases, not_to_confuse, code; \
     question: options [{key, text}] до 8, recommendation; report: refs {commits, files, \
     notes, tasks}; idea: origin human|agent (обязателен), priority, horizon, links; \
     release: version, date, git_tag, commits",
    "properties": {
        "kind": {"type": "string", "description":
            "changelog: feat|fix|refactor|docs|research|ops|other (нет — other); insight: gotcha|failure|experiment|discovery|decision. Отверг подход — kind: decision, в data.decision: {options: [отвергнутое], chosen, rationale: «отвергнуто, потому что…»} (не на верхнем уровне data); или failure с результатом"},
        "version": {"type": "string", "minLength": 1, "maxLength": VERSION_MAX_CHARS,
            "description": format!("release: версия, обязательна (1–{VERSION_MAX_CHARS} символа)")},
        "date": {"type": "string", "description": "release: YYYY-MM-DD (по умолчанию сегодня, UTC)"},
        "experiment": {"type": "object",
            "description": "insight experiment: {hypothesis, method, result, metrics, revisit_if}; объект, не строка",
            "properties": {
                "hypothesis": {"type": "string"},
                "method": {"type": "string"},
                "result": {"type": "string", "enum": EXPERIMENT_RESULTS},
            }},
        "evidence": {"type": "object",
            "description": "доказательство theorem: что проверено, каким методом, итог — три непустые строки",
            "properties": {
                "checked": {"type": "string"},
                "method": {"type": "string"},
                "result": {"type": "string"},
            },
            "required": ["checked", "method", "result"]},
        "decision": {"type": "object",
            "description": format!(
                "insight decision — ADR: context, options (отвергнутые варианты, до \
                 {DECISION_OPTIONS_MAX}), chosen, rationale, consequences, decided_by \
                 human|agent, revisit_if"),
            "properties": {
                "options": {"type": "array", "items": {"type": "string"},
                            "maxItems": DECISION_OPTIONS_MAX},
                "decided_by": {"type": "string", "enum": ["human", "agent"]},
            }},
        // итог внутренней работы (M7.3 §6.3 п. 4)
        "work": {"type": "string", "description": "work: j:<id> работы из пакета memory_recall event=work"},
        "items": {"type": "array", "items": {"type": "object"}, "description":
            "work: итог по элементам пакета [{n | target, …}] по его схеме; отказ от элемента — {n | target, skip: причина}"},
        "skip": {"type": "string", "description": "work: отказ от всей работы — причина, без items"},
    }})
}

/// Схема аргумента `session_id` ([`SESSION_ARG_TOOLS`]).
/// Элемент `triggers` (M8.3): схема полей, а не «объект» — без неё модели угадывали поля
/// (`{error: …}`) и получали 422, лишний ход (замер M8.3, Claude, задача Z2).
fn trigger_schema() -> Value {
    json!({"type": "object",
           "properties": {
               "type": {"type": "string", "enum": ["file_glob", "command_regex", "error_regex", "keyword"]},
               "pattern": {"type": "string"},
               "tools": {"type": "array", "items": {"type": "string"}}},
           "required": ["type", "pattern"]})
}

fn session_id() -> Value {
    json!({"type": "string", "description":
        "явная сессия учёта и отметок; по умолчанию — X-Zam-Session, с ним не расходится (иначе 400)"})
}

/// Схема `scope` `memory_search` (M8.10 §17.2): поля с типами — без них модели угадывали тип
/// (`include_knowledge: "true"`, `solution: true`, имя решения вместо GUID) и получали 400.
/// `additionalProperties` открыт: REST знает ещё `spaces`, `include_human`.
///
/// Только у `memory_search` **[решение исполнителя M8.10]**: прирост `tools/list` ограничен 300
/// токенами (§17.2), пара схем стоит ≈ 290 (bge-m3), вторая копия у `memory_cache_put` его
/// удвоила бы; `memory_cache_put` ссылается на `memory_search` описанием, приведение и ошибки с
/// путём поля у него те же ([`scope_filters`]). Числа — тест `scope_filters_schema_typed`.
fn scope_schema() -> Value {
    json!({"type": "object", "properties": {
        "solution": {"type": "string",
                     "description": "GUID решения; по умолчанию — текущее, поле не нужно"},
        "include_knowledge": {"type": "boolean"},
        "include_rules": {"type": "boolean"},
        "all_solutions": {"type": "boolean"},
        "include_team": {"type": "boolean"},
        "team_only": {"type": "boolean"},
        "path_prefix": {"type": "string"},
        "area": {"type": "string"},
    }})
}

/// Схема `filters` `memory_search` (M8.10 §17.2): списки — массивы (виды целей, надёжность,
/// виды insight — перечнями REST, статусы — строки), `decided_by` — `human | agent`, `file` —
/// путь файла. Перечень без `"type": "string"` — тип задаёт сам перечень (JSON Schema), так
/// дешевле в `tools/list` ([`scope_schema`]).
fn filters_schema() -> Value {
    use crate::api::insights::INSIGHT_KINDS;
    use crate::api::search::KINDS;
    let list = |values: &[&str]| json!({"type": "array", "items": {"enum": values}});
    json!({"type": "object", "properties": {
        "kinds": list(&KINDS),
        "status": {"type": "array", "items": {"type": "string"}},
        "certainty": list(&["axiom", "theorem", "hypothesis"]),
        "insight_kinds": list(&INSIGHT_KINDS),
        "decided_by": {"enum": ["human", "agent"]},
        "file": {"type": "string"},
    }})
}

/// Определения инструментов (собираются один раз).
pub fn definitions() -> &'static [Tool] {
    static DEFS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
        ToolName::ALL
            .into_iter()
            .map(|t| {
                let Value::Object(schema) = t.schema() else {
                    unreachable!("схема инструмента — объект");
                };
                // мир инструментов закрыт (`openWorldHint: false`): только своя память, без
                // внешних систем (M8.3, признак `mcp_tool_hints`)
                Tool::new(t.as_str(), t.description(), Arc::new(schema)).with_annotations(
                    ToolAnnotations::new()
                        .read_only(t.read_only())
                        .destructive(t.destructive())
                        .open_world(false),
                )
            })
            .collect()
    });
    &DEFS
}

/// Ключ `_meta` инструмента в `tools/list`: Claude Code грузит схему сразу, без ToolSearch (M8.7
/// §6, `[mcp] always_load`).
pub const ALWAYS_LOAD_META: &str = "anthropic/alwaysLoad";

/// Инструменты `tools/list` для настройки `[mcp] always_load` (M8.7 §6): у названных —
/// `_meta: {"anthropic/alwaysLoad": true}`, у прочих (и при пустом списке) — без `_meta`, как
/// [`definitions`]. Имена проверены конфигурацией; неизвестное здесь просто не совпадёт.
pub fn definitions_for(always_load: &[String]) -> Vec<Tool> {
    definitions()
        .iter()
        .map(|t| {
            if always_load.iter().any(|n| n == t.name.as_ref()) {
                let mut meta = serde_json::Map::new();
                meta.insert(ALWAYS_LOAD_META.into(), Value::Bool(true));
                t.clone().with_meta(rmcp::model::MetaObject(meta))
            } else {
                t.clone()
            }
        })
        .collect()
}

/// Итог вызова инструмента.
pub struct Output {
    pub text: String,
    pub is_error: bool,
    /// Код ошибки для `_meta` результата (`is_error`; M7.6 §9.3 п. 5).
    pub problem: Option<ProblemMeta>,
}

/// Ключ `_meta` результата-ошибки с кодом (M7.6 §9.3 п. 5, CR-25).
pub const PROBLEM_META_KEY: &str = "zeroaimemory/problem";

/// Код ошибки инструмента: статус HTTP, `type` problem (RFC 9457; без своего типа —
/// `about:blank`) и `code` расширения problem, если он есть.
pub struct ProblemMeta {
    pub status: u16,
    pub kind: String,
    pub code: Option<String>,
}

impl ProblemMeta {
    /// Только статус: `about:blank`.
    fn blank(status: StatusCode) -> Self {
        Self {
            status: status.as_u16(),
            kind: "about:blank".into(),
            code: None,
        }
    }

    /// Код неуспеха инструмента: ответ REST — его статус, `type` и `code`; отказ инструмента — его
    /// статус; неверные аргументы — 400; сбой — 500.
    fn of(f: &Fail) -> Self {
        match f {
            Fail::Rest { reply, .. } => {
                let p = reply.json();
                Self {
                    status: reply.status.as_u16(),
                    kind: p["type"].as_str().unwrap_or("about:blank").to_string(),
                    code: p["code"].as_str().map(str::to_string),
                }
            }
            Fail::Problem { status, .. } => Self::blank(*status),
            Fail::Invalid(_) => Self::blank(StatusCode::BAD_REQUEST),
            Fail::Internal(_) => Self::blank(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    /// `_meta` результата: `{"zeroaimemory/problem": {status, type, code?}}`.
    fn meta(&self) -> MetaObject {
        let mut v = json!({ "status": self.status, "type": self.kind });
        if let Some(c) = &self.code {
            v["code"] = json!(c);
        }
        let mut m = JsonObject::new();
        m.insert(PROBLEM_META_KEY.into(), v);
        MetaObject(m)
    }
}

impl Output {
    /// Расход вызова — число последней строки `~N tok` (то, что видит агент; M6 §7.1).
    pub fn tokens(&self) -> u64 {
        self.text
            .trim_end()
            .rsplit('\n')
            .next()
            .and_then(|l| l.trim().strip_prefix('~'))
            .and_then(|l| l.strip_suffix(" tok"))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| count_tokens(&self.text) as u64)
    }

    pub fn into_result(self) -> CallToolResult {
        let content = vec![ContentBlock::text(self.text)];
        if self.is_error {
            let mut r = CallToolResult::error(content);
            r.meta = self.problem.map(|p| p.meta());
            r
        } else {
            CallToolResult::success(content)
        }
    }
}

/// Успешный результат: Markdown или JSON ответа REST.
enum Done {
    Md(String),
    Json(Value),
}

/// Неуспех инструмента — результат `isError: true`.
enum Fail {
    /// Ответ REST с ошибкой и подсказка инструмента; `detail` — текст вместо `detail` REST (428
    /// у `memory_update_entry`, M8.10 §17.1), `_meta` — по-прежнему из ответа.
    Rest {
        reply: Box<Reply>,
        hint: Option<String>,
        detail: Option<String>,
    },
    /// Отказ самого инструмента с семантикой HTTP (секрет не найден — 404, имя
    /// неоднозначно — 409): тот же вид текста, что у problem REST.
    Problem { status: StatusCode, detail: String },
    /// Некорректные аргументы.
    Invalid(String),
    /// Сбой внутреннего вызова.
    Internal(String),
}

impl Fail {
    fn hint(self, h: impl Into<String>) -> Fail {
        match self {
            Fail::Rest { reply, detail, .. } => Fail::Rest {
                reply,
                hint: Some(h.into()),
                detail,
            },
            f => f,
        }
    }
}

type Res = Result<Done, Fail>;

/// Вызов инструмента: ответ или ошибка как результат с `~N tok` в конце.
pub async fn call(tool: ToolName, rest: &Rest, mut args: JsonObject) -> Output {
    let r = match tool {
        ToolName::Search => search(rest, &args).await,
        ToolName::Read => read(rest, &args).await,
        ToolName::CachePut => cache_put(rest, &args).await,
        ToolName::Tree => tree(rest, &args).await,
        ToolName::Write => write(rest, &args).await,
        ToolName::Log => log(rest, &mut args).await,
        ToolName::UpdateEntry => update_entry(rest, &args).await,
        ToolName::Link => link(rest, &args).await,
        ToolName::Recall => recall(rest, &args).await,
        ToolName::Vault => vault(rest, &args).await,
        ToolName::Code => code(rest, &args).await,
    };
    match r {
        Ok(Done::Md(s)) => Output {
            text: with_tokens(s),
            is_error: false,
            problem: None,
        },
        Ok(Done::Json(v)) => Output {
            text: with_tokens(v.to_string()),
            is_error: false,
            problem: None,
        },
        Err(f) => Output {
            text: with_tokens(fail_text(&f)),
            is_error: true,
            problem: Some(ProblemMeta::of(&f)),
        },
    }
}

/// Инструменты с аргументом `session_id` — явной сессией вызова (M6 §16 п. 19, CR-8); у
/// `memory_log` — с M7.3: итог внутренней работы принимает только захватившая сессия, а клиент
/// без заголовка захватывает работу `memory_recall {event: "work", session_id}`.
pub const SESSION_ARG_TOOLS: [ToolName; 4] = [
    ToolName::Recall,
    ToolName::Search,
    ToolName::Read,
    ToolName::Log,
];

/// Аргумент `session_id` инструмента из [`SESSION_ARG_TOOLS`] без пробелов по краям (пусто или
/// нет — `None`; у прочих инструментов не читается). Не строка — текст ошибки.
pub fn session_arg(tool: ToolName, args: Option<&JsonObject>) -> Result<Option<String>, String> {
    if !SESSION_ARG_TOOLS.contains(&tool) {
        return Ok(None);
    }
    match args.and_then(|a| a.get("session_id")) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty())),
        Some(_) => Err("session_id: строка".into()),
    }
}

/// Ответ-ошибка инструмента с семантикой HTTP (`Ошибка <код> …`) и `~N tok` — до вызова REST.
pub fn problem(status: StatusCode, detail: String) -> Output {
    Output {
        text: with_tokens(fail_text(&Fail::Problem { status, detail })),
        is_error: true,
        problem: Some(ProblemMeta::blank(status)),
    }
}

/// Текст с последней строкой `~N tok` (уже есть — как есть).
fn with_tokens(mut s: String) -> String {
    let last = s.trim_end().rsplit('\n').next().unwrap_or("").trim();
    let has = last
        .strip_prefix('~')
        .and_then(|t| t.strip_suffix(" tok"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if has {
        return s;
    }
    let n = count_tokens(&s);
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    s.push_str(&format!("~{n} tok"));
    s
}

/// Текст ошибки: problem (`title`, `detail`) и что делать дальше.
fn fail_text(f: &Fail) -> String {
    match f {
        Fail::Invalid(m) => format!("Ошибка аргументов: {m}"),
        Fail::Problem { status, detail } => format!(
            "Ошибка {} {}: {detail}",
            status.as_u16(),
            status.canonical_reason().unwrap_or("Error")
        ),
        Fail::Internal(m) => format!("Внутренняя ошибка MCP: {m}"),
        Fail::Rest {
            reply,
            hint,
            detail,
        } => {
            let mut s = problem_text(reply, detail.as_deref());
            if let Some(h) = hint {
                s.push('\n');
                s.push_str(h);
            }
            s
        }
    }
}

/// Текст ответа REST с ошибкой: «Ошибка <код> <title>: <detail>» и что делать дальше; `own` —
/// текст инструмента вместо `detail` REST (M8.10 §17.1). У 428 `detail` REST с заголовком HTTP
/// (`If-Match`) агенту не выводится — его заменяет подсказка о `rev`/`base_rev`.
fn problem_text(reply: &Reply, own: Option<&str>) -> String {
    let p = reply.json();
    let status = reply.status;
    let title = p["title"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("Error").to_string());
    let mut s = format!("Ошибка {} {title}", status.as_u16());
    let http_only = |d: &str| status == StatusCode::PRECONDITION_REQUIRED && d.contains("If-Match");
    match own.or_else(|| p["detail"].as_str()) {
        Some(d) if own.is_some() => s.push_str(&format!(": {d}")),
        Some(d) if http_only(d) => {}
        Some(d) if !d.is_empty() => s.push_str(&format!(": {d}")),
        _ if p.is_null() && !reply.body.is_empty() => {
            s.push_str(&format!(": {}", truncate(&reply.text(), 500)));
        }
        _ => {}
    }
    if let Some(code) = p["code"].as_str() {
        s.push_str(&format!(" (код {code})"));
    }
    match status {
        StatusCode::CONFLICT => {
            let rev = p
                .get("current_rev")
                .or_else(|| p.get("rev"))
                .and_then(Value::as_i64);
            if let Some(rev) = rev {
                s.push_str(&format!(
                    "\nТекущая ревизия — {rev}. Перечитайте цель (memory_read), учтите чужие \
                     правки и повторите с ревизией {rev} (base_rev у заметки, rev у записи)."
                ));
            }
            if let Some(c) = p["candidates"].as_array() {
                s.push_str("\nПохожие записи:");
                for x in c {
                    s.push_str(&format!(
                        "\n- i:{} «{}» {}",
                        x["id"].as_str().unwrap_or("?"),
                        x["title"].as_str().unwrap_or(""),
                        x["status"].as_str().unwrap_or("")
                    ));
                }
                s.push_str(
                    "\nДополнить — memory_update_entry action=append; заменить — action=supersede; \
                     записать всё равно — memory_log с force: true.",
                );
            }
            if let Some(d) = p["diff"].as_str().filter(|d| !d.is_empty()) {
                s.push_str(&format!(
                    "\nИзменения с вашей ревизии:\n```diff\n{}\n```",
                    truncate(d, DIFF_MAX_CHARS)
                ));
            }
        }
        // свой текст инструмента (`memory_update_entry`) уже называет `rev` и запись
        StatusCode::PRECONDITION_REQUIRED if own.is_none() => s.push_str(
            "\nНужна текущая ревизия: rev у записи журнала, base_rev у заметки — её даёт \
             memory_read (или карточка memory_search).",
        ),
        StatusCode::TOO_MANY_REQUESTS => {
            if let Some(r) = reply
                .headers
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
            {
                s.push_str(&format!("\nПовторите через {r} с."));
            }
        }
        _ => {}
    }
    s
}

/// Первые `max` символов (с многоточием, если длиннее).
fn truncate(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

// ---- аргументы ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Md,
    Json,
}

fn fmt(args: &JsonObject) -> Result<Fmt, Fail> {
    match opt_str(args, "format")? {
        None | Some("md") => Ok(Fmt::Md),
        Some("json") => Ok(Fmt::Json),
        Some(_) => Err(Fail::Invalid("format: md или json".into())),
    }
}

fn opt_str<'a>(args: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Fail> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(Fail::Invalid(format!("{key}: строка"))),
    }
}

fn req_str<'a>(args: &'a JsonObject, key: &str) -> Result<&'a str, Fail> {
    opt_str(args, key)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Fail::Invalid(format!("нужен {key}")))
}

/// Целое (число или строка из цифр — так ревизию иногда передают агенты).
fn opt_int(args: &JsonObject, key: &str) -> Result<Option<i64>, Fail> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.is_i64() => Ok(n.as_i64()),
        Some(Value::String(s)) if s.trim().parse::<i64>().is_ok() => Ok(s.trim().parse().ok()),
        Some(_) => Err(Fail::Invalid(format!("{key}: целое число"))),
    }
}

/// Логические поля `scope` ([`scope_filters`]).
const SCOPE_BOOLS: [&str; 5] = [
    "include_knowledge",
    "include_rules",
    "all_solutions",
    "include_team",
    "team_only",
];
/// Поля-списки `filters` и пример значения для текста ошибки ([`scope_filters`]).
const FILTER_LISTS: [(&str, &str); 4] = [
    ("kinds", "insight"),
    ("status", "active"),
    ("certainty", "theorem"),
    ("insight_kinds", "gotcha"),
];

/// `scope` и `filters` `memory_search` и `memory_cache_put` до REST (M8.10 §17.2): логические
/// поля `scope` — `true | false` или строки `"true" | "false"` (приводятся); поле-список
/// `filters` строкой — список из одного элемента **[решение исполнителя M8.10]**; иной тип —
/// [`Fail::Invalid`] с путём поля; `scope.solution` не GUID — подсказка, что поле не нужно;
/// `null` и неизвестные поля уходят в REST как есть (их проверяет он: ошибка разбора называет
/// путь поля). Нет поля — `None`.
fn scope_filters(args: &JsonObject) -> Result<(Option<Value>, Option<Value>), Fail> {
    let object = |key: &str| -> Result<Option<Map<String, Value>>, Fail> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Object(o)) => Ok(Some(o.clone())),
            Some(_) => Err(Fail::Invalid(format!("{key}: объект {{…}}"))),
        }
    };
    let scope = object("scope")?
        .map(|mut o| -> Result<Value, Fail> {
            for k in SCOPE_BOOLS {
                let v = match o.get(k) {
                    None | Some(Value::Null | Value::Bool(_)) => continue,
                    Some(Value::String(s)) if s.trim() == "true" => true,
                    Some(Value::String(s)) if s.trim() == "false" => false,
                    Some(_) => {
                        return Err(Fail::Invalid(format!(
                            "scope.{k}: ожидается true или false"
                        )));
                    }
                };
                o.insert(k.into(), Value::Bool(v));
            }
            let guid = |v: &Value| {
                v.as_str()
                    .is_some_and(|s| s.trim().parse::<zam_core::SolutionGuid>().is_ok())
            };
            if o.get("solution").is_some_and(|v| !v.is_null() && !guid(v)) {
                return Err(Fail::Invalid(
                    "scope.solution — GUID решения, не имя; текущее решение — без поля".into(),
                ));
            }
            Ok(Value::Object(o))
        })
        .transpose()?;
    let filters = object("filters")?
        .map(|mut o| -> Result<Value, Fail> {
            for (k, example) in FILTER_LISTS {
                let bad = || {
                    Fail::Invalid(format!(
                        "filters.{k}: список строк, например [\"{example}\"]"
                    ))
                };
                match o.get(k) {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) => {
                        let one = json!([s]);
                        o.insert(k.into(), one);
                    }
                    Some(Value::Array(a)) if a.iter().all(Value::is_string) => {}
                    Some(_) => return Err(bad()),
                }
            }
            Ok(Value::Object(o))
        })
        .transpose()?;
    Ok((scope, filters))
}

/// Поля `keys`, заданные в аргументах (без `null`), — тело запроса REST.
fn pick(args: &JsonObject, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|k| {
            args.get(*k)
                .filter(|v| !v.is_null())
                .map(|v| (k.to_string(), v.clone()))
        })
        .collect()
}

/// Percent-encoding сегмента пути или значения query: всё, кроме `A–Z a–z 0–9 - . _ ~`.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Пространство по умолчанию: решение из `X-Zam-Solution`, иначе `knowledge`.
fn default_space(rest: &Rest) -> String {
    rest.header(crate::api::search::SOLUTION_HEADER)
        .unwrap_or("knowledge")
        .to_string()
}

/// Id записи журнала без префикса ссылки `i:|c:|r:|t:|k:|q:|p:|w:|e:` (или `entry:`).
fn entry_id(raw: &str) -> &str {
    let t = raw.trim();
    match t.split_once(':') {
        Some((p, id)) if p == "entry" || zam_store::is_entry_ref_letter(p) => id,
        _ => t,
    }
}

/// Ссылка графа: `i:|c:|r:|t:|k:|q:|p:|w:<id>` → `e:<id>`, остальное — как есть (отчёт `p:` токену
/// — 404 в REST, как несуществующая запись).
fn graph_ref(raw: &str) -> String {
    let t = raw.trim();
    match t.split_once(':') {
        Some((p, id)) if zam_store::EntryKind::from_ref_letter(p).is_some() => format!("e:{id}"),
        _ => t.to_string(),
    }
}

// ---- вызов REST ----

/// Запрос к REST; не-2xx → [`Fail::Rest`].
async fn call_rest(
    rest: &Rest,
    method: Method,
    uri: &str,
    body: Option<&Value>,
    extra: &[(HeaderName, String)],
) -> Result<Reply, Fail> {
    let r = rest
        .send(method, uri, body, extra)
        .await
        .map_err(Fail::Internal)?;
    if r.status.is_success() {
        Ok(r)
    } else {
        Err(Fail::Rest {
            reply: Box::new(r),
            hint: None,
            detail: None,
        })
    }
}

/// Заголовок `Idempotency-Key` из аргумента `idempotency_key` (`memory_write`, `memory_log`,
/// `memory_update_entry action=review`).
fn idempotency_header(args: &JsonObject) -> Result<Vec<(HeaderName, String)>, Fail> {
    Ok(opt_str(args, "idempotency_key")?
        .map(|k| (HeaderName::from_static("idempotency-key"), k.to_string()))
        .into_iter()
        .collect())
}

fn if_match(rev: i64) -> (HeaderName, String) {
    (header::IF_MATCH, rev.to_string())
}

/// Ответ REST: JSON как есть или Markdown функцией `md`.
fn done(f: Fmt, reply: &Reply, md: impl FnOnce(&Value) -> String) -> Res {
    let v = reply.json();
    Ok(match f {
        Fmt::Json => Done::Json(v),
        Fmt::Md => Done::Md(md(&v)),
    })
}

/// Текст предупреждения ответа для агента: `data_not_carried: decision, experiment` замещения
/// insight (M8.10 §17.6) — строкой «вид взят из прежней записи; data.decision, data.experiment
/// не перенесены — передайте их, если они те же» (одно поле — «data.decision не перенесено —
/// передайте его, если оно то же», правка рецензии T13а, Minor B9); прочие — как есть.
fn warning_text(x: &Value) -> String {
    let Some(s) = x.as_str() else {
        return x.to_string();
    };
    match s
        .strip_prefix(crate::api::insights::DATA_NOT_CARRIED)
        .and_then(|r| r.strip_prefix(": "))
    {
        Some(fields) => {
            let fields: Vec<String> = fields
                .split(", ")
                .filter(|f| !f.is_empty())
                .map(|f| format!("data.{f}"))
                .collect();
            let tail = if fields.len() == 1 {
                "не перенесено — передайте его, если оно то же"
            } else {
                "не перенесены — передайте их, если они те же"
            };
            format!("вид взят из прежней записи; {} {tail}", fields.join(", "))
        }
        None => s.to_string(),
    }
}

/// Строки `> warning: …` по массиву `warnings` ответа.
fn warnings_md(v: &Value) -> String {
    v["warnings"]
        .as_array()
        .map(|w| {
            w.iter()
                .map(|x| format!("\n> warning: {}", warning_text(x)))
                .collect()
        })
        .unwrap_or_default()
}

/// Предупреждения ответа в ту же строку (`memory_update_entry`, M6 §5: ответ — одна строка):
/// ` · warning: <a>; <b>`; нет предупреждений — пусто.
fn warnings_inline(v: &Value) -> String {
    let items: Vec<String> = v["warnings"]
        .as_array()
        .map(|w| w.iter().map(warning_text).collect())
        .unwrap_or_default();
    if items.is_empty() {
        String::new()
    } else {
        format!(" · warning: {}", items.join("; "))
    }
}

// ---- инструменты ----

/// `scope` и `filters` после [`scope_filters`] — в тело запроса.
fn put_scope_filters(body: &mut Map<String, Value>, sf: (Option<Value>, Option<Value>)) {
    for (k, v) in [("scope", sf.0), ("filters", sf.1)] {
        if let Some(v) = v {
            body.insert(k.into(), v);
        }
    }
}

async fn search(rest: &Rest, args: &JsonObject) -> Res {
    req_str(args, "query")?;
    let f = fmt(args)?;
    let sf = scope_filters(args)?;
    let mut body = pick(
        args,
        &[
            "query",
            "mode",
            "top_k",
            "budget_tokens",
            "expand",
            "rerank",
            "include_history",
            "skip_seen",
        ],
    );
    put_scope_filters(&mut body, sf);
    body.insert("format".into(), json!(fmt_str(f)));
    let r = call_rest(
        rest,
        Method::POST,
        "/api/v1/search",
        Some(&Value::Object(body)),
        &[],
    )
    .await?;
    passthrough(f, &r, "Ничего не найдено.")
}

async fn read(rest: &Rest, args: &JsonObject) -> Res {
    if !args.get("items").is_some_and(Value::is_array) {
        return Err(Fail::Invalid("нужен items: [{id, …}]".into()));
    }
    let f = fmt(args)?;
    let mut body = pick(args, &["items", "budget_tokens"]);
    body.insert("format".into(), json!(fmt_str(f)));
    let r = call_rest(
        rest,
        Method::POST,
        "/api/v1/read",
        Some(&Value::Object(body)),
        &[],
    )
    .await?;
    passthrough(f, &r, "")
}

fn fmt_str(f: Fmt) -> &'static str {
    match f {
        Fmt::Md => "md",
        Fmt::Json => "json",
    }
}

/// Ответ REST, уже отформатированный самим маршрутом (`format` в теле).
fn passthrough(f: Fmt, r: &Reply, empty: &str) -> Res {
    Ok(match f {
        Fmt::Json => Done::Json(r.json()),
        Fmt::Md => {
            let t = r.text();
            Done::Md(if t.trim().is_empty() {
                empty.to_string()
            } else {
                t
            })
        }
    })
}

async fn cache_put(rest: &Rest, args: &JsonObject) -> Res {
    req_str(args, "query")?;
    req_str(args, "summary")?;
    let f = fmt(args)?;
    // те же правила `scope` и `filters`, что у `memory_search` (M8.10 §17.2)
    let sf = scope_filters(args)?;
    let mut body = pick(
        args,
        &["query", "summary", "sources", "promote", "include_history"],
    );
    put_scope_filters(&mut body, sf);
    let r = call_rest(
        rest,
        Method::POST,
        "/api/v1/cache",
        Some(&Value::Object(body)),
        &[],
    )
    .await?;
    // одна строка без эха запроса и выжимки (M6 §5): агент их только что прислал
    done(f, &r, |v| {
        let n = v["sources"].as_array().map_or(0, Vec::len);
        let mut s = format!(
            "Выжимка {} · {}t · ист. {n} · {}",
            v["ref"].as_str().unwrap_or("?"),
            v["tokens"],
            v["state"].as_str().unwrap_or("")
        );
        if let Some(p) = v["promoted"].as_str() {
            s.push_str(&format!(" → {p}"));
        }
        // предупреждения ответа (`secret_mark_kept` текста выжимки)
        s.push_str(&warnings_inline(v));
        s
    })
}

async fn tree(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    let (prefix, path) = space_prefix(rest, opt_str(args, "path")?.unwrap_or(""))?;
    let space = tree_space(rest, opt_str(args, "space")?, prefix)?;
    let mut uri = format!("/api/v1/spaces/{}/tree?path={}", enc(&space), enc(path));
    if let Some(d) = opt_int(args, "depth")? {
        uri.push_str(&format!("&depth={d}"));
    }
    let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
    done(f, &r, |v| tree_md(v, path))
}

/// Пространство `memory_tree`: `space` (как префикс: `solution` — решение из `X-Zam-Solution`,
/// GUID — в нижнем регистре; прочее — как есть) или префикс `path`; заданы оба — должны
/// совпадать, иначе ошибка аргумента: какое из двух имел в виду агент, неизвестно (M6.6 §8). Ни
/// того, ни другого — пространство по умолчанию.
fn tree_space(rest: &Rest, arg: Option<&str>, prefix: Option<String>) -> Result<String, Fail> {
    let arg = match arg.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some("solution") => Some(header_solution(rest, "space solution")?),
        Some(g) if zam_core::space::is_guid(g) => Some(g.to_ascii_lowercase()),
        Some(a) => Some(a.to_string()),
    };
    match (arg, prefix) {
        (Some(a), Some(p)) if a != p => Err(Fail::Invalid(format!(
            "space «{a}» и префикс пространства в path ({p}) расходятся — задайте пространство \
             чем-то одним"
        ))),
        (Some(a), _) => Ok(a),
        (None, Some(p)) => Ok(p),
        (None, None) => Ok(default_space(rest)),
    }
}

/// Решение из `X-Zam-Solution` для `solution` в `what` (`space solution`, `path solution:…`);
/// заголовка нет — ошибка аргумента.
fn header_solution(rest: &Rest, what: &str) -> Result<String, Fail> {
    rest.header(crate::api::search::SOLUTION_HEADER)
        .map(str::to_string)
        .ok_or_else(|| {
            Fail::Invalid(format!(
                "{what} — нет заголовка X-Zam-Solution: укажите GUID решения"
            ))
        })
}

/// Префикс пространства в `path` (`memory_tree`, `memory_write`; M6.6 §8) по правилу CLI
/// [`zam_core::space::split_space`]: пространство REST (`solution:` — решение из
/// `X-Zam-Solution`; `None` — префикса нет) и путь без `/` по краям. Исключение MCP — форма
/// `<слово>:/…`, слово которой правило не знает **[решение координатора, задача 7]**:
/// 26-символьный id пространства ([`zam_core::Id`], как принимает REST) — это пространство
/// (прежнее поведение `memory_write`); прочее (`foo:/a`, `Knowledge:/a`, имя решения из заголовка
/// дерева) — ошибка аргумента, а не путь «foo:/a»: раньше это было 404, а молча завести папку
/// «foo:» хуже. `слово:x` без косой — путь, как в CLI.
fn space_prefix<'a>(rest: &Rest, raw: &'a str) -> Result<(Option<String>, &'a str), Fail> {
    use zam_core::space::SpaceSel;
    let (sel, path) = zam_core::space::split_space(raw);
    let space = match sel {
        SpaceSel::Fixed(n) => Some(n.to_string()),
        SpaceSel::Guid(g) => Some(g),
        SpaceSel::Solution => Some(header_solution(rest, "path solution:…")?),
        SpaceSel::Default => match raw.split_once(":/") {
            Some((word, tail)) if !word.is_empty() && !word.contains('/') => {
                if word.len() == 26 && word.parse::<zam_core::Id>().is_ok() {
                    return Ok((Some(word.to_string()), tail.trim_matches('/')));
                }
                return Err(Fail::Invalid(format!(
                    "path: неизвестное пространство «{word}» — rules, knowledge, human, team, \
                     solution, GUID решения или id пространства; без префикса — пространство по \
                     умолчанию"
                )));
            }
            _ => None,
        },
    };
    Ok((space, path))
}

/// Дерево Markdown: строка на узел, отступ — от `base`; у заметки — ревизия и L0. L0 папки —
/// свёртка её детей (`<имя>: <L0>` строками, `zam_index::rollup::folder_l0`): дети есть в
/// выдаче — не печатается (повторяет их); папка на границе глубины — первая строка свёртки и
/// «(+K)» (M6.6 §9, 16б). Сама свёртка (поиск, WebUI) не меняется.
fn tree_md(v: &Value, base: &str) -> String {
    let base_depth = base.split('/').filter(|s| !s.is_empty()).count();
    let items = v["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    // пути родителей узлов выдачи — папки, чьи дети показаны
    let shown: HashSet<&str> = items
        .iter()
        .filter_map(|n| Some(n["path"].as_str()?.rsplit_once('/')?.0))
        .collect();
    let mut s = format!(
        "{}:/{base} — узлов {}",
        v["space"]["name"].as_str().unwrap_or("?"),
        items.len()
    );
    for n in items {
        let path = n["path"].as_str().unwrap_or("");
        let depth = path.split('/').filter(|s| !s.is_empty()).count();
        let indent = "  ".repeat(depth.saturating_sub(base_depth + 1));
        let folder = n["kind"].as_str() == Some("folder");
        s.push_str(&format!(
            "\n{indent}- n:{} {path}{}",
            n["id"].as_str().unwrap_or("?"),
            if folder { "/" } else { "" }
        ));
        if !folder {
            s.push_str(&format!(" rev{}", n["current_rev"]));
        }
        let Some(l0) = n["l0"].as_str().map(str::trim).filter(|l| !l.is_empty()) else {
            continue;
        };
        if !folder {
            s.push_str(&format!(" · {l0}"));
        } else if !shown.contains(path) {
            let mut lines = l0.lines().map(str::trim).filter(|l| !l.is_empty());
            if let Some(first) = lines.next() {
                s.push_str(&format!(" · {first}"));
            }
            let more = lines.count();
            if more > 0 {
                s.push_str(&format!(" (+{more})"));
            }
        }
    }
    s
}

/// `[<пространство>:]<путь>` заметки `memory_write` → (пространство, путь) по [`space_prefix`];
/// без префикса — пространство по умолчанию, пустой путь (`rules:`, `knowledge:/`) — ошибка
/// аргумента.
fn split_path(rest: &Rest, raw: &str) -> Result<(String, String), Fail> {
    let (space, path) = space_prefix(rest, raw)?;
    if path.is_empty() {
        return Err(Fail::Invalid(
            "path: нужен путь заметки после префикса пространства — rules:/<путь>".into(),
        ));
    }
    Ok((
        space.unwrap_or_else(|| default_space(rest)),
        path.to_string(),
    ))
}

/// Id узла по пути (`GET /nodes/by-path`).
async fn node_id(rest: &Rest, space: &str, path: &str) -> Result<String, Fail> {
    // `tier=L0` отдал бы только сводку и ревизию, без id — нужен полный ответ
    let uri = format!(
        "/api/v1/nodes/by-path?space={}&path={}",
        enc(space),
        enc(path)
    );
    let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
    r.json()["node"]["id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| Fail::Internal("ответ by-path без node.id".into()))
}

async fn write(rest: &Rest, args: &JsonObject) -> Res {
    if let Some(c) = args.get("candidate").filter(|v| !v.is_null()) {
        return candidate(rest, args, c).await;
    }
    let f = fmt(args)?;
    let (space, path) = split_path(rest, req_str(args, "path")?)?;
    if space == "team" {
        return Err(Fail::Problem {
            status: StatusCode::FORBIDDEN,
            detail: "team-write: агент не пишет в знания команды; предложите запись через \
                     memory_update_entry action=share"
                .into(),
        });
    }
    let content = opt_str(args, "content")?;
    let ops = args.get("ops").filter(|v| !v.is_null());
    let base_rev = opt_int(args, "base_rev")?;
    // `Idempotency-Key` для всех трёх путей (M6 §16 п. 19, CR-20)
    let key = idempotency_header(args)?;
    let reread = "Перечитайте заметку (memory_read) и повторите с base_rev текущей ревизии.";
    let r = match (content, ops, base_rev) {
        (Some(_), Some(_), _) => {
            return Err(Fail::Invalid("content и ops вместе не передаются".into()));
        }
        (None, None, _) => return Err(Fail::Invalid("нужен content или ops".into())),
        (None, Some(_), None) => {
            return Err(Fail::Invalid(
                "ops требует base_rev — текущую ревизию даёт memory_read".into(),
            ));
        }
        (None, Some(_), Some(rev)) => {
            if args.get("l0").is_some_and(|v| !v.is_null()) {
                return Err(Fail::Invalid("l0 задаётся только вместе с content".into()));
            }
            let id = node_id(rest, &space, &path).await?;
            let mut body = pick(args, &["ops", "message", "reject_secrets"]);
            body.insert("base_rev".into(), json!(rev));
            call_rest(
                rest,
                Method::PATCH,
                &format!("/api/v1/nodes/{}", enc(&id)),
                Some(&Value::Object(body)),
                &key,
            )
            .await
            .map_err(|e| e.hint(reread))?
        }
        (Some(_), None, Some(rev)) => {
            let id = node_id(rest, &space, &path).await?;
            let body = pick(args, &["content", "l0", "message", "reject_secrets"]);
            let mut extra = vec![if_match(rev)];
            extra.extend(key.iter().cloned());
            call_rest(
                rest,
                Method::PUT,
                &format!("/api/v1/nodes/{}", enc(&id)),
                Some(&Value::Object(body)),
                &extra,
            )
            .await
            .map_err(|e| e.hint(reread))?
        }
        (Some(_), None, None) => {
            let mut body = pick(args, &["content", "l0", "message", "reject_secrets"]);
            body.insert("space".into(), json!(space));
            body.insert("path".into(), json!(path));
            body.insert("kind".into(), json!("note"));
            call_rest(
                rest,
                Method::POST,
                "/api/v1/nodes",
                Some(&Value::Object(body)),
                &key,
            )
            .await
            .map_err(|e| {
                e.hint(
                    "Если заметка уже есть — прочитайте её (memory_read) и передайте base_rev, \
                     чтобы заменить текст.",
                )
            })?
        }
    };
    done(f, &r, |v| {
        format!(
            "Записано n:{} {space}:/{} rev{}{}",
            v["id"].as_str().unwrap_or("?"),
            v["path"].as_str().unwrap_or(&path),
            v["current_rev"],
            warnings_md(v)
        )
    })
}

/// Описание поля `candidate` схемы `memory_write` (M9.1, правила проекта §8.6; до 300 символов).
pub const CANDIDATE_DESCRIPTION: &str = "кандидат в правила вместо записи: scope all — Rules (path \
     rules:/<путь>), project — правила проекта (path solution:/rules/<путь>); content до 200 \
     токенов, без URL и блоков кода; reason 20–2000 символов; решает человек";

/// Расхождение `candidate.scope` и формы пути (M9.1, правила проекта §8.6).
const CANDIDATE_SCOPE_MISMATCH: &str =
    "candidate.scope: project — путь solution:/rules/<путь>; all — rules:/<путь>";

/// Цель кандидата по форме пути `raw` (M9.1, правила проекта §8.6): `rules:/<путь>` — `all`;
/// `solution:/rules/<путь>` и `<GUID>:/rules/<путь>` — `project` с GUID (префикса или
/// `X-Zam-Solution`); путь правила — без `rules/`. Иная форма — `None` (ошибка аргумента у
/// вызывающего); `solution:` без заголовка — ошибка.
fn candidate_form(
    rest: &Rest,
    raw: &str,
) -> Result<Option<(RuleScope, Option<String>, String)>, Fail> {
    use zam_core::space::{SpaceSel, project_rule_rel, split_space};
    let (sel, path) = split_space(raw.trim());
    Ok(match sel {
        SpaceSel::Fixed("rules") if !path.is_empty() => {
            Some((RuleScope::All, None, path.to_string()))
        }
        SpaceSel::Solution | SpaceSel::Guid(_) => {
            let Some(rel) = project_rule_rel(path) else {
                return Ok(None);
            };
            let guid = match sel {
                SpaceSel::Guid(g) => g,
                _ => header_solution(rest, "path solution:…")?,
            };
            Some((RuleScope::Project, Some(guid), rel.to_string()))
        }
        _ => None,
    })
}

/// Кандидат в правила `memory_write {path, content, candidate: {reason, basis?, scope?}}` →
/// `POST /proposals {type: "rule", path, content, reason, basis, scope?, solution?}` (M7.3 §6.7
/// п. 2; M9.1, правила проекта §8.6): цель — по форме пути (`rules:/<путь>` — Rules,
/// `solution:/rules/<путь>` и `<GUID>:/rules/<путь>` — правила проекта), `scope` — та же цель
/// (иначе ошибка аргумента); без `base_rev`, `ops` и `l0`; решает человек в WebUI.
async fn candidate(rest: &Rest, args: &JsonObject, c: &Value) -> Res {
    let f = fmt(args)?;
    let Some((form, guid, path)) = candidate_form(rest, req_str(args, "path")?)? else {
        return Err(Fail::Invalid(
            "candidate — для пути rules:/<путь> (Rules) или solution:/rules/<путь> (правила \
             проекта)"
                .into(),
        ));
    };
    let scope = match c.get("scope").filter(|v| !v.is_null()) {
        None => form,
        Some(v) => match v.as_str().and_then(RuleScope::parse) {
            Some(s) if s == form => s,
            _ => return Err(Fail::Invalid(CANDIDATE_SCOPE_MISMATCH.into())),
        },
    };
    for k in ["ops", "base_rev", "l0"] {
        if args.get(k).is_some_and(|v| !v.is_null()) {
            return Err(Fail::Invalid(format!(
                "{k} и candidate вместе не передаются: кандидат — новый текст правила (content)"
            )));
        }
    }
    let content = opt_str(args, "content")?
        .ok_or_else(|| Fail::Invalid("candidate: нужен content — текст правила".into()))?;
    let c = c
        .as_object()
        .ok_or_else(|| Fail::Invalid("candidate: {reason, basis?, scope?}".into()))?;
    let reason = c.get("reason").and_then(Value::as_str).ok_or_else(|| {
        Fail::Invalid(
            "candidate.reason: почему это правило для всех проектов или для этого проекта".into(),
        )
    })?;
    let mut body = json!({"type": "rule", "path": path, "content": content, "reason": reason});
    if let Some(b) = c.get("basis").filter(|v| !v.is_null()) {
        body["basis"] = b.clone();
    }
    // правило проекта — цель и решение; у Rules тело прежнее (старый сервер его понимает)
    let (address, what) = match (scope, guid) {
        (RuleScope::Project, Some(g)) => {
            body["scope"] = json!(scope.as_str());
            body["solution"] = json!(g);
            (
                format!("solution:/rules/{path}"),
                "Кандидат в правила проекта",
            )
        }
        _ => (format!("rules:/{path}"), "Кандидат в Rules"),
    };
    let r = call_rest(rest, Method::POST, "/api/v1/proposals", Some(&body), &[]).await?;
    done(f, &r, |v| {
        let o = v["proposal"].as_str().unwrap_or("?");
        if v["existing"] == true {
            format!(
                "Кандидат уже есть: {o} {address} ({}) — тот же путь и текст",
                v["status"].as_str().unwrap_or("?")
            )
        } else {
            format!(
                "{what} {o} {address} — решает человек (WebUI «Предложения»); свои — GET \
                 /proposals?author=me"
            )
        }
    })
}

/// Итог решения по идее (`decide`, ответ на вопрос-предложение): `Идея w:<id>: <статус>`, при
/// «начать» — ` → задача k:<id>`. Статус — значение в базе (строка M5.7); подпись статуса — у
/// итога разбора ([`review_outcome`]).
fn idea_outcome(v: &Value) -> String {
    let idea = if v["idea"].is_object() {
        &v["idea"]
    } else {
        &v["entry"]
    };
    let mut s = format!(
        "Идея w:{}: {}",
        idea["id"].as_str().unwrap_or("?"),
        idea["status"].as_str().unwrap_or("?")
    );
    s.push_str(&idea_task_tail(v));
    s
}

/// ` → задача k:<id>` ответа с задачей идеи («начать», разбор `plan`); задачи нет — пусто.
fn idea_task_tail(v: &Value) -> String {
    v["task"]["id"]
        .as_str()
        .map(|t| format!(" → задача k:{t}"))
        .unwrap_or_default()
}

/// Подпись статуса идеи (M6.5 §4, как в WebUI); незнакомый статус — как есть.
fn idea_status_label(status: &str) -> &str {
    match status {
        "new" => "Непросмотрено",
        "returned" => "На доработку",
        "accepted" => "В плане",
        "declined" => "Отклонена",
        "done" => "Сделано",
        "deferred" => "Отложена",
        "proposed" => "Предложена",
        other => other,
    }
}

/// Итог разбора идеи (`review`, M6.5 §5) одной строкой: `Идея w:<id>: <подпись статуса> · разбор
/// <outcome>`, у `plan` — ` → задача k:<id>`; повтор по `idempotency_key` — ` · повтор (записано
/// ранее)`.
fn review_outcome(v: &Value) -> String {
    let idea = &v["entry"];
    let mut s = format!(
        "Идея w:{}: {} · разбор {}{}",
        idea["id"].as_str().unwrap_or("?"),
        idea_status_label(idea["status"].as_str().unwrap_or("?")),
        idea["data"]["review"]["outcome"].as_str().unwrap_or("?"),
        idea_task_tail(v)
    );
    if v["replay"] == true {
        s.push_str(" · повтор (записано ранее)");
    }
    // предупреждения ответа (`secret_mark_kept` задачи плана)
    s.push_str(&warnings_inline(v));
    s
}

/// Ссылка записи журнала `i:<id>` (буква — по виду).
fn entry_ref_of(e: &Value) -> String {
    let kind = e["kind"].as_str().unwrap_or("entry");
    let prefix = zam_store::EntryKind::parse(kind).map_or("e", zam_store::EntryKind::ref_letter);
    format!("{prefix}:{}", e["id"].as_str().unwrap_or("?"))
}

/// Короткая строка записи журнала для ответов изменения (M6 §5): `i:<id> rev<N>[ · статус][ ·
/// ax|th|hyp]` — без заголовка (агент знает, что менял), статус — только не `active`.
fn entry_short(e: &Value) -> String {
    let mut s = format!("{} rev{}", entry_ref_of(e), e["rev"]);
    if let Some(x) = e["status"].as_str().filter(|x| *x != "active") {
        s.push_str(&format!(" · {x}"));
    }
    if let Some(x) = e["certainty"].as_str() {
        s.push_str(&format!(" · {}", zam_core::certainty_short(x)));
    }
    s
}

/// Строка записи журнала: `i:<id> insight/<вид> «заголовок» rev<N> · status · certainty`.
fn entry_line(e: &Value) -> String {
    let kind = e["kind"].as_str().unwrap_or("entry");
    let prefix = zam_store::EntryKind::parse(kind).map_or("e", zam_store::EntryKind::ref_letter);
    let mut s = format!("{prefix}:{} {kind}", e["id"].as_str().unwrap_or("?"));
    if let Some(k) = e["data"]["kind"].as_str() {
        s.push_str(&format!("/{k}"));
    }
    s.push_str(&format!(
        " «{}» rev{}",
        e["title"].as_str().unwrap_or(""),
        e["rev"]
    ));
    for k in ["status", "certainty"] {
        if let Some(x) = e[k].as_str() {
            s.push_str(&format!(" · {x}"));
        }
    }
    s
}

async fn log(rest: &Rest, args: &mut JsonObject) -> Res {
    let f = fmt(args)?;
    let kind = req_str(args, "kind")?;
    // итог внутренней работы (M7.3 §6.3 п. 4): без заголовка, не запись журнала
    if kind == "work" {
        return work_result(rest, args, f).await;
    }
    if zam_store::EntryKind::parse(kind).is_none() {
        return Err(Fail::Invalid(
            "kind: changelog, insight, release, term, task, idea, question, report или work".into(),
        ));
    }
    req_str(args, "title")?;
    let report = kind == "report";
    let team = opt_str(args, "scope")? == Some("team");
    if team && !matches!(kind, "insight" | "term") {
        return Err(Fail::Invalid(
            "scope=team: kind может быть только insight или term".into(),
        ));
    }
    let share_reason = if team {
        Some(req_str(args, "share_reason")?.to_string())
    } else {
        None
    };
    let space = if team {
        "knowledge".to_string()
    } else {
        opt_str(args, "space")?
            .map(str::to_string)
            .unwrap_or_else(|| default_space(rest))
    };
    let keys = [
        "kind",
        "title",
        "body",
        "data",
        "tags",
        "area",
        "message",
        "certainty",
        "status",
        "triggers",
        "links",
        "refs",
        "scope",
        "force",
        "supersedes_id",
        "supersedes_rev",
    ];
    let mut body = pick(args, &keys);
    if team {
        body.insert("scope".into(), json!("global"));
    }
    // `supersedes_id` — ссылкой (`i:<id>`, `e:<id>`, как в подсказке 428) или голым id: REST
    // принимает только голый (рецензия T13а, Minor 2), как `id` у `memory_update_entry`
    if let Some(Value::String(s)) = body.get_mut("supersedes_id") {
        *s = entry_id(s).to_string();
    }
    // замещение при записи: 428 REST (метки `‹secret-…›` без `supersedes_rev`) называет
    // `supersedes_rev` и замещаемую запись, а не `If-Match` (правка рецензии T13а, Important 2)
    let supersedes = args
        .get("supersedes_id")
        .and_then(Value::as_str)
        .map(entry_ref_arg);
    if report {
        // у отчёта прочие поля REST отклонит 400 (неизвестное поле) — агент увидит причину;
        // `images` (base64 до `reports.mcp_max_bytes`) переносится без копии
        if let Some(images) = args.remove("images").filter(|v| !v.is_null()) {
            body.insert("images".into(), images);
        }
    }
    let extra = idempotency_header(args)?;
    let r = call_rest(
        rest,
        Method::POST,
        &format!("/api/v1/spaces/{}/entries", enc(&space)),
        Some(&Value::Object(body)),
        &extra,
    )
    .await
    .map_err(|e| match &supersedes {
        Some(r) => match rev_fail_in(e, "supersedes_rev", r) {
            Ok(f) | Err(f) => f,
        },
        None => e,
    })
    .map_err(|e| if report { report_hint(e) } else { e })?;
    if report {
        // отчёт — для человека: агенту только ссылка (тела и `p:` нет, спецификация §7)
        return done(f, &r, |v| {
            format!("Отчёт записан: {}", v["url"].as_str().unwrap_or("?"))
        });
    }
    if team {
        let entry = r.json();
        let proposal = call_rest(
            rest,
            Method::POST,
            "/api/v1/proposals",
            Some(&json!({
                "type": "team",
                "source": entry_ref_of(&entry),
                "reason": share_reason.unwrap_or_default(),
            })),
            &[],
        )
        .await?;
        return Ok(match f {
            Fmt::Json => Done::Json(json!({"entry": entry, "team": proposal.json()})),
            Fmt::Md => Done::Md(format!(
                "Записано {}{} · {}",
                entry_line(&entry),
                warnings_inline(&entry),
                share_line(&proposal.json())
            )),
        });
    }
    done(f, &r, |v| {
        let mut s = format!("Записано {}", entry_line(v));
        if let Some(d) = v["dedup"].as_str() {
            s.push_str(&format!(" · dedup {d}"));
        }
        if let Some(old) = v.get("superseded").filter(|o| o.is_object()) {
            s.push_str(&format!(" · замещена {}", entry_ref_of(old)));
        }
        s.push_str(&warnings_md(v));
        s
    })
}

/// Итог внутренней работы `memory_log {kind: "work", data: {work: "j:<id>", items: […],
/// skip?}}` → `POST /works/{id}/result` (M7.3 §6.3 п. 4); `idempotency_key` — заголовок
/// `Idempotency-Key`. Ответ — принято, отклонено с причинами, пропущено.
async fn work_result(rest: &Rest, args: &JsonObject, f: Fmt) -> Res {
    let data = args.get("data").and_then(Value::as_object).ok_or_else(|| {
        Fail::Invalid("work: data {work: \"j:<id>\", items: […], skip?: \"<причина>\"}".into())
    })?;
    let work = data
        .get("work")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Fail::Invalid("data.work: j:<id> работы из пакета".into()))?;
    let id = work.strip_prefix("j:").unwrap_or(work);
    let mut body: Map<String, Value> = ["items", "skip"]
        .into_iter()
        .filter_map(|k| {
            data.get(k)
                .filter(|v| !v.is_null())
                .map(|v| (k.to_string(), v.clone()))
        })
        .collect();
    // явная сессия аргументом (как у `memory_recall`): она же стала `X-Zam-Session` вызова
    if let Some(s) = opt_str(args, "session_id")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("session_id".into(), json!(s));
    }
    let extra = idempotency_header(args)?;
    let r = call_rest(
        rest,
        Method::POST,
        &format!("/api/v1/works/{}/result", enc(id)),
        Some(&Value::Object(body)),
        &extra,
    )
    .await?;
    done(f, &r, work_result_md)
}

/// Итог работы в Markdown: состояние, счёт и причины отказов.
fn work_result_md(v: &Value) -> String {
    let n = |k: &str| v[k].as_array().map_or(0, Vec::len);
    let mut s = format!(
        "Итог {} принят ({}): принято {}, отклонено {}, отказ {}, без итога {}",
        v["work"].as_str().unwrap_or("?"),
        v["state"].as_str().unwrap_or("?"),
        n("accepted"),
        n("rejected"),
        n("skip"),
        n("skipped"),
    );
    for r in v["rejected"].as_array().into_iter().flatten() {
        s.push_str(&format!(
            "\n- n {} {}: {}",
            r["n"],
            r["target"].as_str().unwrap_or(""),
            r["reason"].as_str().unwrap_or("")
        ));
    }
    // записи принятого, которые не сделаны при закрытии (кандидат в Rules: повтор, предел)
    for w in v["warnings"].as_array().into_iter().flatten() {
        s.push_str(&format!("\n- предупреждение: {}", w.as_str().unwrap_or("")));
    }
    s
}

/// Подсказка к отказу MCP-отчёта по размеру (413) или сроку чтения тела (408): большой отчёт
/// идёт через `zam report` (multipart потоком, без base64 и предела `reports.mcp_max_bytes`).
fn report_hint(e: Fail) -> Fail {
    match &e {
        Fail::Rest { reply, .. }
            if matches!(
                reply.status,
                StatusCode::PAYLOAD_TOO_LARGE | StatusCode::REQUEST_TIMEOUT
            ) =>
        {
            e.hint(REPORT_CLI_HINT)
        }
        _ => e,
    }
}

/// Действия `memory_update_entry`, у которых REST требует `If-Match` (все идут `PATCH
/// /entries/{id}`): без `rev` — 428 без запроса (M8.10 §17.1). `supersede` и `retract` не
/// проверяются: у REST `If-Match` для них необязателен.
const REV_ACTIONS: [&str; 5] = ["revisit", "certify", "append", "status", "triggers"];

/// Ссылка записи, как её передал агент (`k:<id>`, `i:<id>`, …); голый id и `entry:<id>` —
/// `e:<id>`.
fn entry_ref_arg(raw: &str) -> String {
    let t = raw.trim();
    match t.split_once(':') {
        Some((p, _)) if p != "e" && zam_store::is_entry_ref_letter(p) => t.to_string(),
        _ => format!("e:{}", entry_id(t)),
    }
}

/// Текст 428 `memory_update_entry` (M8.10 §17.1): нужен `rev` записи `r` — где его взять и что
/// сделать. Текущую ревизию в ответ не кладём: защита `If-Match` от потери чужой правки потеряла
/// бы смысл.
fn rev_required(r: &str) -> String {
    rev_required_in("rev", r)
}

/// Текст 428: нужен параметр `field` — ревизия записи `r` ([`rev_required`]; у `memory_log` с
/// `supersedes_id` — `supersedes_rev`, правка рецензии T13а, Important 2).
fn rev_required_in(field: &str, r: &str) -> String {
    format!(
        "нужен {field} — номер текущей ревизии {r}: memory_read {r} (поле rev) и повтор с {field}"
    )
}

/// Ответ 428 REST с ревизией записи `reference` в параметре `field` (замещение с метками
/// `‹secret-…›` без ревизии и иные) — текст [`rev_required_in`] вместо `detail` REST (у меток —
/// хвост о них), `_meta` — из ответа; иная ошибка — `Err` с ней же.
fn rev_fail_in(e: Fail, field: &str, reference: &str) -> Result<Fail, Fail> {
    match e {
        Fail::Rest { reply, .. } if reply.status == StatusCode::PRECONDITION_REQUIRED => {
            let marks = reply.json()["detail"]
                .as_str()
                .is_some_and(|d| d.contains("‹secret-"));
            let mut detail = rev_required_in(field, reference);
            if marks {
                detail.push_str(" (метки ‹secret-…› нового текста — по виду замещаемой записи)");
            }
            Ok(Fail::Rest {
                reply,
                hint: None,
                detail: Some(detail),
            })
        }
        e => Err(e),
    }
}

/// Ошибка правки записи: ответ 428 REST — [`rev_fail_in`] с `rev`; прочие — с подсказкой о
/// ревизии, как раньше.
fn rev_fail(e: Fail, reference: &str) -> Fail {
    rev_fail_in(e, "rev", reference).unwrap_or_else(|e| {
        e.hint("Ревизию записи (rev) даёт memory_read её id или карточка memory_search.")
    })
}

fn share_line(v: &Value) -> String {
    let proposal = v["proposal"].as_str().unwrap_or("o:?");
    let name = v["confirm_by"]["name"].as_str().unwrap_or("владелец");
    format!("Предложено команде {proposal} · подтвердит {name} в WebUI («Предложения» → «Команде»)")
}

async fn share(f: Fmt, rest: &Rest, args: &JsonObject, source: &str) -> Res {
    let valid_source = source
        .split_once(':')
        .is_some_and(|(letter, _)| letter == "n" || zam_store::is_entry_ref_letter(letter));
    if !valid_source {
        return Err(Fail::Invalid(
            "share: id вида i:<id>, t:<id> или n:<id>".into(),
        ));
    }
    let mut body = json!({
        "type": "team",
        "source": source.trim(),
        "reason": req_str(args, "reason")?,
    });
    if let Some(rev) = opt_int(args, "rev")? {
        body["rev"] = json!(rev);
    }
    let mut contradicts = Vec::new();
    let mut supersedes = None;
    if let Some(links) = args.get("links").filter(|v| !v.is_null()) {
        let links = links
            .as_array()
            .ok_or_else(|| Fail::Invalid("share: links — массив {type, target}".into()))?;
        for link in links {
            let link = link
                .as_object()
                .ok_or_else(|| Fail::Invalid("share: links[] — объект {type, target}".into()))?;
            let kind = req_str(link, "type")?;
            let target = req_str(link, "target")?;
            match kind {
                "contradicts" => contradicts.push(json!(target)),
                "supersedes" if supersedes.is_none() => supersedes = Some(json!(target)),
                "supersedes" => {
                    return Err(Fail::Invalid(
                        "share: supersedes может быть только один".into(),
                    ));
                }
                _ => {
                    return Err(Fail::Invalid(
                        "share: links[].type — contradicts или supersedes".into(),
                    ));
                }
            }
        }
    }
    body["contradicts"] = Value::Array(contradicts);
    if let Some(target) = supersedes {
        body["supersedes"] = target;
    }
    let r = call_rest(rest, Method::POST, "/api/v1/proposals", Some(&body), &[]).await?;
    done(f, &r, share_line)
}

async fn update_entry(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    let raw_ref = req_str(args, "id")?;
    let action = req_str(args, "action")?;
    if action == "share" {
        return share(f, rest, args, raw_ref).await;
    }
    let reference = entry_ref_arg(raw_ref);
    let raw_id = entry_id(raw_ref);
    let id = enc(raw_id);
    let rev = opt_int(args, "rev")?;
    // без `rev` такая правка заведомо не пройдёт: запрос не уходит (M8.10 §17.1)
    if rev.is_none() && REV_ACTIONS.contains(&action) {
        return Err(Fail::Problem {
            status: StatusCode::PRECONDITION_REQUIRED,
            detail: rev_required(&reference),
        });
    }
    let extra: Vec<(HeaderName, String)> = rev.map(if_match).into_iter().collect();
    let entry = format!("/api/v1/entries/{id}");
    let (method, uri, body) = match action {
        "supersede" => (
            Method::POST,
            format!("{entry}/supersede"),
            pick(
                args,
                &[
                    "title",
                    "body",
                    "data",
                    "tags",
                    "area",
                    "message",
                    "certainty",
                    "triggers",
                    "links",
                    "refs",
                    "scope",
                ],
            ),
        ),
        "retract" => (
            Method::POST,
            format!("{entry}/retract"),
            pick(args, &["reason", "message"]),
        ),
        "revisit" => {
            let mut b = pick(args, &["message"]);
            b.insert("status".into(), json!("revisit"));
            (Method::PATCH, entry, b)
        }
        "certify" => {
            if !args.contains_key("certainty") {
                return Err(Fail::Invalid(
                    "certify: нужен certainty (axiom, theorem, hypothesis или null)".into(),
                ));
            }
            let mut b = pick(args, &["reason", "data", "message"]);
            b.insert("certainty".into(), args["certainty"].clone());
            (Method::PATCH, entry, b)
        }
        "append" => {
            let text = opt_str(args, "body")?.ok_or_else(|| {
                Fail::Invalid("append: нужен body — текст для дописывания".into())
            })?;
            // `by` — чья дописка идеи (M6.5 §6): `human` — слова человека из чата, возвращённая
            // идея снова идёт на разбор; сервер принимает его только у правки идеи
            let mut b = pick(args, &["message", "refs", "by"]);
            b.insert("append_body".into(), json!(text));
            (Method::PATCH, entry, b)
        }
        "status" => {
            let status = req_str(args, "status")?;
            let mut b = pick(args, &["reason", "message"]);
            b.insert("status".into(), json!(status));
            // null снимает поле, поэтому — по наличию ключа, а не через pick
            for k in ["next_step", "blocked_by"] {
                if let Some(v) = args.get(k) {
                    b.insert(k.into(), v.clone());
                }
            }
            (Method::PATCH, entry, b)
        }
        "triggers" => (Method::PATCH, entry, triggers_body(args)?),
        "answer" => {
            // `by` обязателен (финальное ревью M4.5, I-2): умолчания нет — чей ответ, знает агент
            if !args.get("by").is_some_and(Value::is_string) {
                return Err(Fail::Invalid(
                    "answer: укажите by: human — ответ человека, by: agent — решение агента".into(),
                ));
            }
            let mut b = pick(
                args,
                &["text", "option", "horizon", "channel", "by", "message"],
            );
            b.entry("channel").or_insert_with(|| json!("chat"));
            let r = call_rest(
                rest,
                Method::POST,
                &format!("{entry}/answer"),
                Some(&Value::Object(b)),
                &[],
            )
            .await?;
            return done(f, &r, |v| {
                let mut s = format!(
                    "Ответ записан {} · решение {}",
                    entry_short(&v["entry"]),
                    entry_short(&v["decision"])
                );
                // ответ на вопрос-предложение: переход идеи (и задача при «начать»)
                if v["idea"].is_object() {
                    s.push_str(" · ");
                    s.push_str(&idea_outcome(v));
                }
                // предупреждения ответа (`secret_mark_kept` текста ответа)
                s.push_str(&warnings_inline(v));
                s
            });
        }
        "propose" => {
            let b = pick(args, &["text", "space", "message"]);
            let r = call_rest(
                rest,
                Method::POST,
                &format!("{entry}/propose"),
                Some(&Value::Object(b)),
                &[],
            )
            .await?;
            return done(f, &r, |v| {
                let (idea, q) = (
                    v["entry"]["id"].as_str().unwrap_or("?"),
                    v["question"]["id"].as_str().unwrap_or("?"),
                );
                // вопрос «вернуть» идею со снятой задачей (§16)
                if v["question"]["data"]["proposal"] == "reopen" {
                    return format!(
                        "Предложено вернуть w:{idea} → вопрос q:{q} · спроси человека: вернуть \
                         или отказаться, решает человек."
                    );
                }
                format!(
                    "Предложено w:{idea} → вопрос q:{q} · спроси человека: начать, отложить или \
                     отказаться, без ответа «начать» не начинай."
                )
            });
        }
        "decide" => {
            // как у answer: решение по идее — слова человека или агента, умолчания нет
            if !args.get("by").is_some_and(Value::is_string) {
                return Err(Fail::Invalid(
                    "decide: укажите by: human — решение человека (его слова); by: agent — \
                     только decline своей идеи"
                        .into(),
                ));
            }
            req_str(args, "decision")?;
            let mut b = pick(
                args,
                &[
                    "decision", "horizon", "reason", "by", "channel", "space", "message",
                ],
            );
            b.entry("channel").or_insert_with(|| json!("chat"));
            let r = call_rest(
                rest,
                Method::POST,
                &format!("{entry}/decide"),
                Some(&Value::Object(b)),
                &[],
            )
            .await?;
            return done(f, &r, idea_outcome);
        }
        "review" => {
            // поля задачи плана — только в `task`: верхние `title` и `body` разбор не читает, и
            // план шагов пропал бы молча; пустая строка — как отсутствие (как у `req_str`)
            let given = |k: &str| match args.get(k) {
                None | Some(Value::Null) => false,
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(_) => true,
            };
            if given("title") || given("body") {
                return Err(Fail::Invalid(
                    "для review план шагов — task.body, заголовок задачи — task.title".into(),
                ));
            }
            // поля и пределы проверяет REST (422 с именем поля); ключ повтора — на один вызов
            // разбора, только из `idempotency_key` (ruling 5: неявного ключа нет)
            let b = pick(
                args,
                &[
                    "outcome", "summary", "missing", "basis", "similar", "task", "space", "message",
                ],
            );
            let r = call_rest(
                rest,
                Method::POST,
                &format!("{entry}/review"),
                Some(&Value::Object(b)),
                &idempotency_header(args)?,
            )
            .await?;
            return done(f, &r, review_outcome);
        }
        "claim" => (
            Method::POST,
            format!("{entry}/claim"),
            pick(args, &["ttl_min", "agent"]),
        ),
        "release" => (Method::POST, format!("{entry}/release"), Map::new()),
        "feedback" => {
            let value = req_str(args, "value")?;
            let body = json!({ "value": value });
            call_rest(
                rest,
                Method::POST,
                &format!("{entry}/feedback"),
                Some(&body),
                &[],
            )
            .await?;
            return Ok(match f {
                Fmt::Json => Done::Json(json!({ "id": raw_id, "value": value })),
                Fmt::Md => Done::Md(format!("Оценка записана: {value}")),
            });
        }
        _ => {
            return Err(Fail::Invalid(
                "action: supersede, retract, revisit, certify, append, feedback, status, \
                 triggers, claim, release, answer, propose, decide, review или share"
                    .into(),
            ));
        }
    };
    let r = call_rest(rest, method, &uri, Some(&Value::Object(body)), &extra)
        .await
        .map_err(|e| rev_fail(e, &reference))?;
    done(f, &r, |v| changed_line(action, v))
}

/// Тело `action=triggers` (M6.6 §8, замечание 13): новый набор триггеров insight целиком, `[]` —
/// снять все; `PATCH` идёт с `If-Match` из `rev`. Объекты проверяет REST тем же разбором, что у
/// `memory_log insight` (`parse_triggers`: тот же 422 `triggers[i]: …`); нет массива — ошибка
/// аргументов, а не пустая правка.
fn triggers_body(args: &JsonObject) -> Result<Map<String, Value>, Fail> {
    let Some(set @ Value::Array(_)) = args.get("triggers") else {
        return Err(Fail::Invalid(
            "triggers: нужен массив [{type, pattern, tools?}] — набор целиком, [] — снять все"
                .into(),
        ));
    };
    let mut b = pick(args, &["message"]);
    b.insert("triggers".into(), set.clone());
    Ok(b)
}

/// Строка ответа правки — одна (M6 §5), предупреждения — в ней же через «; »: замещение —
/// «Новая … · замещена …»; `triggers` — «Обновлено i:<id> rev<N> · триггеров K»; `claim` и
/// `release` — захват ([`claim_line`]; M6.6 §8, замечание 19); прочее — «Обновлено
/// <entry_short>».
fn changed_line(action: &str, v: &Value) -> String {
    let w = warnings_inline(v);
    // замещение: {entry, superseded}; предупреждения записи (`secret_mark_kept` и др.) — у
    // новой записи
    if let Some(new) = v.get("entry").filter(|e| e.is_object()) {
        return format!(
            "Новая {} · замещена {}{}",
            entry_short(new),
            entry_ref_of(&v["superseded"]),
            warnings_inline(new)
        );
    }
    match action {
        "triggers" => format!(
            "Обновлено {} rev{} · триггеров {}{w}",
            entry_ref_of(v),
            v["rev"],
            v["triggers"].as_array().map_or(0, Vec::len)
        ),
        "claim" => format!("{}{w}", claim_line(v)),
        "release" => format!(
            "Захват снят {} · rev{} · {}{w}",
            entry_ref_of(v),
            v["rev"],
            v["status"].as_str().unwrap_or("?")
        ),
        _ => format!("Обновлено {}{w}", entry_short(v)),
    }
}

/// Захват задачи: «Захвачена k:<id> до <yyyy-MM-dd HH:mm:ss> (сессия <s>[, агент <a>]) · rev<N> ·
/// <статус>» — срок временем агента (UTC без `T`, `Z` и смещения, M6 §4.4), как у `zam task
/// claim`.
fn claim_line(v: &Value) -> String {
    let c = &v["data"]["claimed_by"];
    let until = c["until"]
        .as_str()
        .and_then(zam_core::time::agent_ts)
        .unwrap_or_else(|| "?".into());
    let mut who = format!("сессия {}", c["session"].as_str().unwrap_or("?"));
    if let Some(a) = c["agent"].as_str().filter(|a| !a.is_empty()) {
        who.push_str(&format!(", агент {a}"));
    }
    format!(
        "Захвачена {} до {until} ({who}) · rev{} · {}",
        entry_ref_of(v),
        v["rev"],
        v["status"].as_str().unwrap_or("?")
    )
}

async fn link(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    if let Some(edge) = opt_str(args, "remove")? {
        call_rest(
            rest,
            Method::DELETE,
            &format!("/api/v1/edges/{}", enc(edge.trim())),
            None,
            &[],
        )
        .await?;
        return Ok(match f {
            Fmt::Json => Done::Json(json!({ "removed": edge.trim() })),
            Fmt::Md => Done::Md(format!("Связь {} удалена", edge.trim())),
        });
    }
    let (src, kind, dst) = (
        req_str(args, "src")?.trim(),
        req_str(args, "type")?,
        req_str(args, "dst")?.trim(),
    );
    let body = json!({ "src": graph_ref(src), "type": kind, "dst": graph_ref(dst) });
    let r = call_rest(rest, Method::POST, "/api/v1/edges", Some(&body), &[]).await?;
    done(f, &r, |v| link_line(v, src, kind, dst))
}

/// Строка созданной связи: концы — так, как их передал агент (`i:`, `k:`, `n:` …; M6.6 §8,
/// замечание 29), а не `e:<id>` маршрута `/edges` — такой буквы в протоколе нет. У `[[Имя]]` и
/// `[[пространство:путь]]` (M7.6 §9.3 п. 7) — ещё найденная заметка (`n:<id>` ребра).
fn link_line(v: &Value, src: &str, kind: &str, dst: &str) -> String {
    let end = |raw: &str, key: &str| match v[key].as_str().filter(|n| n.starts_with("n:")) {
        Some(n) if raw.starts_with("[[") => format!("{raw} ({n})"),
        _ => raw.to_string(),
    };
    format!(
        "Связь {}: {} —{kind}→ {}",
        v["id"].as_str().unwrap_or("?"),
        end(src, "src"),
        end(dst, "dst")
    )
}

async fn recall(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    req_str(args, "event")?;
    // `session_id` не передан — REST возьмёт `X-Zam-Session` исходного запроса
    let body = pick(
        args,
        &[
            "event",
            "prompt",
            "task",
            "error",
            "tool",
            "session_id",
            "budget_tokens",
            "agent_block_version",
            "source",
            "timeout_ms",
            "limit",
            "kind",
            "deep",
        ],
    );
    let r = call_rest(
        rest,
        Method::POST,
        "/api/v1/recall",
        Some(&Value::Object(body)),
        &[],
    )
    .await?;
    done(f, &r, |v| {
        let text = v["text"].as_str().unwrap_or("").trim_end();
        let mut s = if text.is_empty() {
            "Подсказок нет.".to_string()
        } else {
            text.to_string()
        };
        s.push_str(&warnings_md(v));
        s
    })
}

/// Область Vault из значения `raw` аргумента `key` (`scope`, у `move` — и `to`): `global` и
/// `knowledge` → `knowledge`, `solution` → решение из `X-Zam-Solution`, иначе — как есть (GUID
/// решения; прочее отклонит REST).
fn vault_area(rest: &Rest, key: &str, raw: &str) -> Result<String, Fail> {
    Ok(match raw.trim() {
        "global" | "knowledge" => "knowledge".into(),
        "solution" => rest
            .header(crate::api::search::SOLUTION_HEADER)
            .ok_or_else(|| Fail::Invalid(format!("{key} solution: нет заголовка X-Zam-Solution")))?
            .to_string(),
        s => s.to_string(),
    })
}

/// Пространство Vault из `scope` ([`vault_area`]); не задано — по умолчанию. Второе — задано ли
/// явно.
fn vault_space(rest: &Rest, args: &JsonObject) -> Result<(String, bool), Fail> {
    Ok(match opt_str(args, "scope")?.map(str::trim) {
        None | Some("") => (default_space(rest), false),
        Some(s) => (vault_area(rest, "scope", s)?, true),
    })
}

/// Секреты пространства с именем `name` без учёта регистра (`GET /spaces/{space}/vault?q=`
/// ищет подстроку без учёта регистра; равенство проверяется здесь).
async fn vault_named(rest: &Rest, space: &str, name: &str) -> Result<Vec<Value>, Fail> {
    let uri = format!("/api/v1/spaces/{}/vault?q={}", enc(space), enc(name));
    let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
    let lower = name.to_lowercase();
    Ok(r.json()["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| {
                    m["title"]
                        .as_str()
                        .is_some_and(|t| t.to_lowercase() == lower)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default())
}

/// Секрет с точно таким именем (регистр важен: уникальный индекс имени его учитывает).
fn exact<'a>(items: &'a [Value], name: &str) -> Option<&'a Value> {
    items.iter().find(|m| m["title"].as_str() == Some(name))
}

/// Пространства поиска `get` по имени: явный `scope` — одно; иначе решение из
/// `X-Zam-Solution` (если есть), затем личный Vault.
fn vault_candidates(rest: &Rest, args: &JsonObject) -> Result<Vec<String>, Fail> {
    let (space, explicit) = vault_space(rest, args)?;
    let mut out = vec![space];
    if !explicit && out[0] != "knowledge" {
        out.push("knowledge".into());
    }
    Ok(out)
}

/// Как [`vault_locate`] находит запись Vault по `name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByName {
    /// `get`, `rename`, `move`: точное имя в пространствах поиска по порядку, иначе единственное
    /// совпадение без учёта регистра.
    Loose,
    /// `delete`: только точное имя (регистр важен, M7.1 §4.5 п. 4) и только в одной области
    /// поиска (ревью задачи 6 M6.6, M3): удаление по «почти тому же» имени необратимо для агента.
    Exact,
}

/// Секрет по `id` или `name` ([`ByName`]). `Loose`: точное совпадение в пространствах по
/// порядку, иначе единственное совпадение без учёта регистра; несколько таких — 409 со списком,
/// ни одного — 404 с пространствами поиска. `Exact` (у `delete`): точное имя есть в нескольких
/// пространствах поиска — 409 со списком `v:<id>` и областей, порядок не решает; точного нет, а
/// без учёта регистра есть — 404 со списком точных имён (`v:<id>`, область).
async fn vault_locate(rest: &Rest, args: &JsonObject, by: ByName) -> Result<Value, Fail> {
    if let Some(id) = opt_str(args, "id")? {
        // ссылка дайджеста `v:<id>` (раздел «Окружение») — как голый id
        let id = id.trim();
        return Ok(json!({ "id": id.strip_prefix("v:").unwrap_or(id) }));
    }
    let name = req_str(args, "name")?.trim();
    let spaces = vault_candidates(rest, args)?;
    let mut found = Vec::new();
    for sp in &spaces {
        found.push(vault_named(rest, sp, name).await?);
    }
    let exact_all: Vec<&Value> = found
        .iter()
        .filter_map(|items| exact(items, name))
        .collect();
    // `- v:<id> «<имя>» · <область>` — без значений
    let refs = |items: &[&Value]| -> String {
        items
            .iter()
            .map(|m| {
                format!(
                    "- v:{} «{}» · {}",
                    m["id"].as_str().unwrap_or("?"),
                    m["title"].as_str().unwrap_or(""),
                    m["space"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if by == ByName::Exact && exact_all.len() > 1 {
        return Err(Fail::Problem {
            status: StatusCode::CONFLICT,
            detail: format!(
                "имя «{name}» есть в нескольких областях Vault — укажи scope или v:<id>:\n{}",
                refs(&exact_all)
            ),
        });
    }
    if let Some(m) = exact_all.first() {
        return Ok((*m).clone());
    }
    let mut loose: Vec<Value> = found.into_iter().flatten().collect();
    if by == ByName::Exact && !loose.is_empty() {
        let near: Vec<&Value> = loose.iter().collect();
        return Err(Fail::Problem {
            status: StatusCode::NOT_FOUND,
            detail: format!(
                "секрета с точным именем «{name}» нет (искали: {}); удаление — только по точному \
                 имени (регистр важен) или v:<id>, то же имя в другом регистре:\n{}",
                spaces.join(", "),
                refs(&near)
            ),
        });
    }
    match loose.len() {
        1 => Ok(loose.remove(0)),
        0 => Err(Fail::Problem {
            status: StatusCode::NOT_FOUND,
            detail: format!("секрет «{name}» не найден (искали: {})", spaces.join(", ")),
        }),
        _ => {
            let list: Vec<String> = loose.iter().map(vault_meta_line).collect();
            Err(Fail::Problem {
                status: StatusCode::CONFLICT,
                detail: format!(
                    "имени «{name}» без учёта регистра соответствуют несколько секретов — \
                     укажите точное имя или id:\n{}",
                    list.join("\n")
                ),
            })
        }
    }
}

/// Запись для `delete`, `rename`, `move` с метаданными (имя, область, ревизия): по `name` —
/// [`vault_locate`] (`by`: у `delete` — [`ByName::Exact`]), по `id` (`v:<id>` — как голый id) —
/// `GET /vault/{id}` без раскрытия.
async fn vault_target(rest: &Rest, args: &JsonObject, by: ByName) -> Result<Value, Fail> {
    let m = vault_locate(rest, args, by).await?;
    if m.get("title").is_some() {
        return Ok(m);
    }
    let id = m["id"].as_str().unwrap_or("");
    let uri = format!("/api/v1/vault/{}", enc(id));
    Ok(call_rest(rest, Method::GET, &uri, None, &[]).await?.json())
}

/// Открытые поля окружения из аргументов `set` (`purpose`, `address`, `limits`, `notes`):
/// только заданные; пределы проверяет REST.
fn vault_env_fields(args: &JsonObject) -> Result<serde_json::Map<String, Value>, Fail> {
    let mut out = serde_json::Map::new();
    for k in VAULT_ENV_FIELDS {
        if let Some(v) = opt_str(args, k)? {
            out.insert(k.into(), json!(v));
        }
    }
    Ok(out)
}

/// Открытые поля окружения, которые принимает `memory_vault set`.
const VAULT_ENV_FIELDS: [&str; 4] = ["purpose", "address", "limits", "notes"];

fn vault_meta_line(m: &Value) -> String {
    format!(
        "- {} «{}» · {} · {} · rev{}",
        m["id"].as_str().unwrap_or("?"),
        m["title"].as_str().unwrap_or(""),
        m["data"]["type"].as_str().unwrap_or("?"),
        m["space"].as_str().unwrap_or("?"),
        m["rev"]
    )
}

fn vault_locked_md(v: &Value) -> String {
    if v["locked"].as_bool() == Some(true) {
        format!(
            "\n> Vault заблокирован: {}",
            v["reason"].as_str().unwrap_or("мастер-ключ недоступен")
        )
    } else {
        String::new()
    }
}

async fn vault(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    match req_str(args, "action")? {
        "list" => {
            let (space, _) = vault_space(rest, args)?;
            let mut uri = format!("/api/v1/spaces/{}/vault", enc(&space));
            if let Some(q) = opt_str(args, "name")? {
                uri.push_str(&format!("?q={}", enc(q)));
            }
            let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
            done(f, &r, |v| {
                let items = v["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let mut s = format!("Vault {space}: секретов {}", items.len());
                for m in items {
                    s.push('\n');
                    s.push_str(&vault_meta_line(m));
                }
                s.push_str(&vault_locked_md(v));
                s
            })
        }
        "get" => {
            let m = vault_locate(rest, args, ByName::Loose).await?;
            let id = m["id"].as_str().unwrap_or("").to_string();
            // раскрытие — `?reveal=1`: аудит `vault.reveal` с сессией и машиной делает REST
            let r = call_rest(
                rest,
                Method::GET,
                &format!("/api/v1/vault/{}?reveal=1", enc(&id)),
                None,
                &[],
            )
            .await?;
            done(f, &r, |v| {
                let mut s = format!(
                    "«{}» ({id}, {})",
                    v["title"].as_str().unwrap_or(""),
                    v["data"]["type"].as_str().unwrap_or("?")
                );
                for k in zam_store::VAULT_OPEN_FIELDS {
                    if let Some(x) = v["data"][k].as_str() {
                        s.push_str(&format!("\n{k}: {x}"));
                    }
                }
                // у записей окружения значение необязательно: нет — строки `value` нет
                if let Some(x) = v["secret"].as_str() {
                    s.push_str(&format!("\nvalue: {x}"));
                }
                s
            })
        }
        "set" => {
            let value = opt_str(args, "value")?;
            let name = req_str(args, "name")?.trim().to_string();
            let kind = opt_str(args, "type")?;
            let fields = vault_env_fields(args)?;
            let (space, _) = vault_space(rest, args)?;
            // только точное имя: DB_PASS и db_pass — разные секреты
            let same = vault_named(rest, &space, &name).await?;
            let r = match exact(&same, &name) {
                Some(m) => {
                    let id = m["id"].as_str().unwrap_or("").to_string();
                    let mut body = json!({});
                    if let Some(v) = value {
                        body["secret"] = json!(v);
                    }
                    // PATCH заменяет `data` целиком: заданные поля сливаются с прежними
                    if kind.is_some() || !fields.is_empty() {
                        let mut data = m["data"].as_object().cloned().unwrap_or_default();
                        if let Some(k) = kind {
                            data.insert("type".into(), json!(k));
                        }
                        data.extend(fields);
                        body["data"] = Value::Object(data);
                    }
                    if body.as_object().is_some_and(|o| o.is_empty()) {
                        return Err(Fail::Invalid(
                            "set: нечего менять — нужен value или открытые поля".into(),
                        ));
                    }
                    // `data` слита с прочитанной ревизией: правка с `If-Match`, иначе чужая
                    // правка между чтением и записью молча потерялась бы
                    let guard: Vec<(HeaderName, String)> =
                        m["rev"].as_i64().map(if_match).into_iter().collect();
                    call_rest(
                        rest,
                        Method::PATCH,
                        &format!("/api/v1/vault/{}", enc(&id)),
                        Some(&body),
                        &guard,
                    )
                    .await
                    .map_err(|e| match e {
                        Fail::Rest { ref reply, .. } if reply.status == StatusCode::CONFLICT => e
                            .hint(
                                "Запись изменилась, пока шла правка: повторите memory_vault set.",
                            ),
                        e => e,
                    })?
                }
                None => {
                    let kind = kind.unwrap_or("password");
                    if value.is_none() && !zam_store::VAULT_ENV_TYPES.contains(&kind) {
                        return Err(Fail::Invalid(
                            "set: нужен value (без значения — только type host или environment)"
                                .into(),
                        ));
                    }
                    let mut data = serde_json::Map::new();
                    data.insert("type".into(), json!(kind));
                    data.extend(fields);
                    let mut body = json!({ "title": name, "data": data });
                    if let Some(v) = value {
                        body["secret"] = json!(v);
                    }
                    call_rest(
                        rest,
                        Method::POST,
                        &format!("/api/v1/spaces/{}/vault", enc(&space)),
                        Some(&body),
                        &[],
                    )
                    .await?
                }
            };
            done(f, &r, |v| format!("Сохранено\n{}", vault_meta_line(v)))
        }
        // удаление мягкое: ревизии и аудит `vault.delete` остаются (M6.6 §7, решение 11); имя в
        // двух областях без `scope` — ошибка со списком, а не запись по порядку поиска (M3 ревью);
        // имя — только точное (M7.1 §4.5 п. 4)
        "delete" => {
            let m = vault_target(rest, args, ByName::Exact).await?;
            let id = m["id"].as_str().unwrap_or("").to_string();
            let uri = format!("/api/v1/vault/{}", enc(&id));
            call_rest(rest, Method::DELETE, &uri, None, &[]).await?;
            Ok(match f {
                Fmt::Json => Done::Json(json!({ "deleted": id })),
                Fmt::Md => Done::Md(format!(
                    "Удалено (ревизии и аудит остаются)\n{}",
                    vault_meta_line(&m)
                )),
            })
        }
        "rename" => {
            let new_name = req_str(args, "new_name")?.trim().to_string();
            let m = vault_target(rest, args, ByName::Loose).await?;
            let id = m["id"].as_str().unwrap_or("").to_string();
            // имя — с `If-Match` прочитанной ревизии: чужая правка между чтением и записью — 409
            let guard: Vec<(HeaderName, String)> =
                m["rev"].as_i64().map(if_match).into_iter().collect();
            let r = call_rest(
                rest,
                Method::PATCH,
                &format!("/api/v1/vault/{}", enc(&id)),
                Some(&json!({ "title": new_name })),
                &guard,
            )
            .await
            .map_err(|e| match e {
                Fail::Rest { ref reply, .. } if reply.status == StatusCode::CONFLICT => e.hint(
                    "Имя занято — другое new_name; запись изменилась — повторите memory_vault rename.",
                ),
                e => e,
            })?;
            // прежнее имя — сервер не создаёт ревизию (M4 ревью)
            done(f, &r, |v| {
                let what = if v["rev"] == m["rev"] {
                    "Имя то же — без изменений"
                } else {
                    "Переименовано"
                };
                format!("{what}\n{}", vault_meta_line(v))
            })
        }
        // перенос — маршрутом сервера: значение не раскрывается, id и история те же (решение 12)
        "move" => {
            let to = vault_area(rest, "to", req_str(args, "to")?)?;
            let m = vault_target(rest, args, ByName::Loose).await?;
            let id = m["id"].as_str().unwrap_or("").to_string();
            let r = call_rest(
                rest,
                Method::POST,
                &format!("/api/v1/vault/{}/move", enc(&id)),
                Some(&json!({ "space": to })),
                &[],
            )
            .await?;
            done(f, &r, |v| {
                let mut moved = m.clone();
                moved["space"] = json!(v["agent_solution_id"].as_str().unwrap_or("knowledge"));
                moved["rev"] = v["rev"].clone();
                let what = if v["rev"] == m["rev"] {
                    "Уже в этой области — без изменений"
                } else {
                    "Перенесено"
                };
                format!("{what}\n{}", vault_meta_line(&moved))
            })
        }
        _ => Err(Fail::Invalid(
            "action: get, set, list, delete, rename или move".into(),
        )),
    }
}

// ---- memory_code (M5.6 §9) ----

/// Символов в списке кандидатов `symbol`/`refs` (поиск `GET /code/symbols`).
const CODE_SYMBOLS_LIST: usize = 20;
/// Строк списков Markdown (кто ссылается, знания, изменённые, потребители) не больше; остаток —
/// «… ещё N», полный список — `format: json`.
const CODE_LIST_MD: usize = 20;
/// «На что ссылается файл» в карточке Markdown — не больше.
const CODE_USES_MD: usize = 15;

/// `memory_code`: карта, карточка символа, «кто ссылается», влияние правки — поверх
/// `GET /code/map`, `GET /code/symbols[/{путь#qual}]`, `POST /code/impact` (права — маршрутов).
async fn code(rest: &Rest, args: &JsonObject) -> Res {
    let f = fmt(args)?;
    match req_str(args, "action")? {
        "map" => code_map(rest, args, f).await,
        "symbol" => code_symbol(rest, args, f, false).await,
        "refs" => code_symbol(rest, args, f, true).await,
        "impact" => code_impact(rest, args, f).await,
        _ => Err(Fail::Invalid("action: map, symbol, refs или impact".into())),
    }
}

/// Непустая строка аргумента без пробелов по краям.
fn opt_text<'a>(args: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Fail> {
    Ok(opt_str(args, key)?.map(str::trim).filter(|s| !s.is_empty()))
}

/// Карта — текст `GET /code/map` как есть (тот же, что у REST и `zam code map`) и
/// предупреждения ответа (`rank pending`, `focus rank timeout`).
async fn code_map(rest: &Rest, args: &JsonObject, f: Fmt) -> Res {
    let mut q = vec![format!("format={}", fmt_str(f))];
    if let Some(b) = opt_int(args, "budget_tokens")? {
        q.push(format!("budget_tokens={b}"));
    }
    match args.get("focus") {
        None | Some(Value::Null) => {}
        Some(v @ Value::Object(_)) => q.push(format!("focus={}", enc(&v.to_string()))),
        Some(_) => {
            return Err(Fail::Invalid(
                "focus: объект {paths?, idents?, text?}".into(),
            ));
        }
    }
    if let Some(p) = opt_text(args, "path")? {
        q.push(format!("area={}", enc(p)));
    }
    let uri = format!("/api/v1/code/map?{}", q.join("&"));
    let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
    done(f, &r, |v| {
        let mut s = v["text"].as_str().unwrap_or("").trim_end().to_string();
        s.push_str(&warnings_md(v));
        s
    })
}

/// Адрес символа `путь#qual` строки поиска или карточки для показа. У `qual` вида якоря строки
/// (`L10`, `L1-L2`; M6 §12а) `путь#L10` адресует строку файла (REST — 400), поэтому показ —
/// путь, `qual` и `id` карточки ([`sym_addr`]).
fn sym_ref(v: &Value) -> String {
    let (path, qual) = (
        v["path"].as_str().unwrap_or("?"),
        v["qual"].as_str().unwrap_or("?"),
    );
    match v["id"].as_i64().filter(|_| zam_code::is_line_anchor(qual)) {
        Some(id) => format!("{path} · {qual} · id {id}"),
        None => format!("{path}#{qual}"),
    }
}

/// Адрес карточки для `query`: `путь#qual`, у якоря строки — `id` (`GET /code/symbols/{id}`).
fn sym_addr(v: &Value) -> String {
    let qual = v["qual"].as_str().unwrap_or("?");
    match v["id"].as_i64().filter(|_| zam_code::is_line_anchor(qual)) {
        Some(id) => id.to_string(),
        None => format!("{}#{qual}", v["path"].as_str().unwrap_or("?")),
    }
}

/// Подсказка к символу с `qual` вида якоря строки (M6 §12а).
const LINE_ANCHOR_HINT: &str = "имя — якорь строки: адрес путь#qual указывает на строку файла; \
     карточка — query=<id> (id меняется при перезагрузке файла) или уточните path";

/// Предупреждения `extra` и ответа `v` строками `> warning: …` (сначала свои).
fn with_warnings(mut s: String, v: &Value, extra: &[String]) -> String {
    for w in extra {
        s.push_str(&format!("\n> warning: {w}"));
    }
    s.push_str(&warnings_md(v));
    s
}

/// JSON ответа с предупреждениями `extra` в начале массива `warnings`.
fn json_with_warnings(mut v: Value, extra: &[String]) -> Value {
    if extra.is_empty() {
        return v;
    }
    let mut all: Vec<Value> = extra.iter().map(|w| json!(w)).collect();
    if let Some(a) = v["warnings"].as_array() {
        all.extend(a.iter().cloned());
    }
    if let Value::Object(o) = &mut v {
        o.insert("warnings".into(), Value::Array(all));
    }
    v
}

/// `symbol` и `refs`: адрес `путь#qual` — сразу карточка (`path` тогда не нужен —
/// предупреждение); иначе поиск, одно точное совпадение (`qual` или имя) — карточка с
/// предупреждениями поиска, иначе список адресов. Символа нет в карте (REST
/// [`crate::error::CODE_SYMBOL_NOT_FOUND`]) — не ошибка; прочие 404 (карта выключена, нет
/// решения) — ошибка.
async fn code_symbol(rest: &Rest, args: &JsonObject, f: Fmt, refs_only: bool) -> Res {
    let query = req_str(args, "query")?.trim();
    let path = opt_text(args, "path")?;
    let mut extra: Vec<String> = Vec::new();
    let addr = match zam_code::split_ref(query) {
        // число — `id` карточки (так адресуется символ с `qual` вида якоря строки `L10`, M6 §12а;
        // имя символа с цифры не начинается)
        _ if !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit()) => {
            if let Some(p) = path {
                extra.push(format!(
                    "path «{}» не учтён: query — уже id карточки",
                    zam_store::shown_ref(p)
                ));
            }
            query.to_string()
        }
        (_, Some(_)) => {
            if let Some(p) = path {
                extra.push(format!(
                    "path «{}» не учтён: query — уже адрес путь#qual",
                    zam_store::shown_ref(p)
                ));
            }
            query.to_string()
        }
        (_, None) => {
            let mut uri = format!(
                "/api/v1/code/symbols?q={}&limit={CODE_SYMBOLS_LIST}",
                enc(query)
            );
            if let Some(p) = path {
                uri.push_str(&format!("&path={}", enc(p)));
            }
            let r = call_rest(rest, Method::GET, &uri, None, &[]).await?;
            let v = r.json();
            let hits = v["symbols"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let exact: Vec<&Value> = hits
                .iter()
                .filter(|h| h["qual"] == query || h["name"] == query)
                .collect();
            match exact.as_slice() {
                [one] => {
                    // предупреждения поиска (`rank pending`) — и у карточки
                    extra.extend(
                        v["warnings"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_string),
                    );
                    if zam_code::is_line_anchor(one["qual"].as_str().unwrap_or("")) {
                        extra.push(LINE_ANCHOR_HINT.to_string());
                    }
                    sym_addr(one)
                }
                _ => return done(f, &r, |v| symbols_md(v, query)),
            }
        }
    };
    let uri = format!("/api/v1/code/symbols/{}", enc(&addr));
    let r = match call_rest(rest, Method::GET, &uri, None, &[]).await {
        Ok(r) => r,
        Err(Fail::Rest { reply, .. })
            if reply.json()["type"] == crate::error::CODE_SYMBOL_NOT_FOUND =>
        {
            return Ok(match f {
                Fmt::Json => Done::Json(json_with_warnings(
                    json!({"symbol": null, "ref": addr, "callers": [], "knowledge": [],
                           "warnings": []}),
                    &extra,
                )),
                Fmt::Md => Done::Md(with_warnings(
                    format!(
                        "Символ «{}» в карте не найден: проверьте адрес путь#qual \
                         (memory_code action=symbol по имени) или обновите карту — \
                         `zam code sync`.",
                        zam_store::shown_ref(&addr)
                    ),
                    &Value::Null,
                    &extra,
                )),
            });
        }
        Err(e) => return Err(e),
    };
    let v = r.json();
    Ok(match (f, refs_only) {
        (Fmt::Json, true) => Done::Json(json_with_warnings(
            json!({
                "symbol": v["symbol"],
                "callers": v["callers"],
                "tokens": count_tokens(&json!([v["symbol"], v["callers"]]).to_string()),
                "warnings": [],
            }),
            &extra,
        )),
        (Fmt::Json, false) => Done::Json(json_with_warnings(v, &extra)),
        (Fmt::Md, true) => Done::Md(with_warnings(callers_md(&v), &Value::Null, &extra)),
        (Fmt::Md, false) => Done::Md(with_warnings(card_md(&v), &Value::Null, &extra)),
    })
}

/// Список кандидатов поиска символа: адрес, вид, строка, сигнатура.
fn symbols_md(v: &Value, query: &str) -> String {
    let hits = v["symbols"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if hits.is_empty() {
        return format!(
            "Символ «{query}» в карте не найден (поиск по имени и qual; карту обновляет \
             `zam code sync`).{}",
            warnings_md(v)
        );
    }
    let mut s = format!(
        "Символы «{query}» — {}: уточните path или адрес путь#qual",
        hits.len()
    );
    for h in hits {
        s.push_str(&format!(
            "\n- `{}` {} стр. {}",
            sym_ref(h),
            h["kind"].as_str().unwrap_or("?"),
            h["line"]
        ));
        if zam_code::is_line_anchor(h["qual"].as_str().unwrap_or("")) {
            s.push_str(&format!(" ({LINE_ANCHOR_HINT})"));
        }
        if let Some(sig) = h["sig"].as_str().filter(|x| !x.is_empty()) {
            s.push_str(&format!(" · {sig}"));
        }
    }
    s.push_str(&warnings_md(v));
    s
}

/// Элементы через `sep` (до `max`, остаток `rest` — «… ещё N»).
fn capped_list(
    items: &[Value],
    max: usize,
    rest: usize,
    sep: &str,
    line: impl Fn(&Value) -> String,
) -> String {
    let mut parts: Vec<String> = items.iter().take(max).map(line).collect();
    let left = items.len().saturating_sub(max) + rest;
    if left > 0 {
        parts.push(format!("… ещё {left} (полный список — format: json)"));
    }
    parts.join(sep)
}

fn caller_line(c: &Value) -> String {
    format!("{} ×{}", c["path"].as_str().unwrap_or("?"), c["count"])
}

/// «Кто ссылается» карточки: файлы со ссылками на имя символа.
fn callers_md(v: &Value) -> String {
    let sym = &v["symbol"];
    let addr = sym_ref(sym);
    let name = sym["name"].as_str().unwrap_or("?");
    let callers = v["callers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if callers.is_empty() {
        return format!("`{addr}` — ссылок из других файлов не найдено (по имени `{name}`).");
    }
    // популярное имя — сотни файлов: потолок строк, как у прочих списков (ревью задачи 7)
    format!(
        "`{addr}` — кто ссылается (по имени `{name}`), файлов {}:\n{}",
        callers.len(),
        capped_list(callers, CODE_LIST_MD, 0, "\n", |c| format!(
            "- {}",
            caller_line(c)
        ))
    )
}

/// Знание о файле или символе: ссылка, название, вид, состояние ссылки, адрес.
fn knowledge_line(k: &Value) -> String {
    let path = k["path"].as_str().unwrap_or("?");
    let target = match k["symbol"].as_str() {
        Some(q) => format!("{path}#{q}"),
        None => path.to_string(),
    };
    format!(
        "- {} «{}» {} · {} · `{target}`",
        k["id"].as_str().unwrap_or("?"),
        k["title"].as_str().unwrap_or(""),
        k["kind"].as_str().unwrap_or(""),
        k["state"].as_str().unwrap_or("")
    )
}

/// Знания выдачи — до [`CODE_LIST_MD`] строк, остаток (и `knowledge_left` REST) — «… ещё N».
fn knowledge_md(v: &Value, title: &str) -> String {
    let items = v["knowledge"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if items.is_empty() {
        return String::new();
    }
    let left = v["knowledge_left"].as_u64().unwrap_or(0) as usize;
    format!(
        "\n{title} ({}):\n{}",
        items.len() + left,
        capped_list(items, CODE_LIST_MD, left, "\n", knowledge_line)
    )
}

/// Карточка символа: определение, кто ссылается, на что ссылается файл, знания.
fn card_md(v: &Value) -> String {
    let sym = &v["symbol"];
    let mut s = format!(
        "### `{}` — {}, строки {}–{}",
        sym_ref(sym),
        sym["kind"].as_str().unwrap_or("?"),
        sym["line"],
        sym["end_line"]
    );
    if let Some(sig) = sym["sig"].as_str().filter(|x| !x.is_empty()) {
        s.push_str(&format!("\n`{sig}`"));
    }
    let callers = v["callers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    s.push_str(&if callers.is_empty() {
        "\nКто ссылается: не найдено (по имени)".to_string()
    } else {
        format!(
            "\nКто ссылается: {}",
            capped_list(callers, CODE_LIST_MD, 0, ", ", caller_line)
        )
    });
    let uses = v["uses"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !uses.is_empty() {
        s.push_str(&format!(
            "\nФайл ссылается на: {}",
            capped_list(uses, CODE_USES_MD, 0, ", ", |u| format!(
                "{} ({}) ×{}",
                u["name"].as_str().unwrap_or("?"),
                u["kind"].as_str().unwrap_or("?"),
                u["count"]
            ))
        ));
    }
    s.push_str(&knowledge_md(v, "Знания"));
    s
}

/// Влияние правки: `files` (`{path, symbols?}`) или один `path` без хэшей символов — знания о
/// пути (у агента без `zam` хэшей нет, §9); решение — из `X-Zam-Solution`.
async fn code_impact(rest: &Rest, args: &JsonObject, f: Fmt) -> Res {
    let files = match (
        args.get("files").filter(|v| !v.is_null()),
        opt_text(args, "path")?,
    ) {
        (Some(_), Some(_)) => {
            return Err(Fail::Invalid("path и files вместе не передаются".into()));
        }
        (Some(v @ Value::Array(_)), None) => v.clone(),
        (Some(_), None) => {
            return Err(Fail::Invalid("files: массив [{path, symbols?}]".into()));
        }
        (None, Some(p)) => json!([{"path": p}]),
        (None, None) => return Err(Fail::Invalid("impact: нужен path или files".into())),
    };
    let solution = rest
        .header(crate::api::search::SOLUTION_HEADER)
        .ok_or_else(|| Fail::Invalid("impact: нужно решение — заголовок X-Zam-Solution".into()))?;
    let body = json!({"solution": solution, "files": files});
    let r = call_rest(rest, Method::POST, "/api/v1/code/impact", Some(&body), &[]).await?;
    done(f, &r, impact_md)
}

fn impact_sym(x: &Value) -> String {
    format!(
        "`{}` ({}, стр. {})",
        sym_ref(x),
        x["kind"].as_str().unwrap_or("?"),
        x["line"]
    )
}

fn consumer_line(c: &Value) -> String {
    let names: Vec<&str> = c["names"]
        .as_array()
        .map(|n| n.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    format!(
        "{} → {} ×{}",
        c["path"].as_str().unwrap_or("?"),
        names.join(", "),
        c["count"]
    )
}

/// Итог влияния: изменённые и удалённые символы, потребители на 1 шаг, знания — каждый список
/// до [`CODE_LIST_MD`] строк (полный — `format: json`).
fn impact_md(v: &Value) -> String {
    let arr = |k: &str| v[k].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let (changed, removed, consumers, paths) = (
        arr("changed"),
        arr("removed"),
        arr("consumers"),
        arr("paths_only"),
    );
    let knowledge = arr("knowledge");
    if changed.is_empty() && removed.is_empty() && consumers.is_empty() && knowledge.is_empty() {
        return format!(
            "Правка не затрагивает символов карты и знаний памяти.{}",
            warnings_md(v)
        );
    }
    let mut s = format!(
        "Влияние правки: изменено символов {}, удалено {}, файлов-потребителей {}, знаний {}",
        changed.len(),
        removed.len(),
        consumers.len(),
        knowledge.len() + v["knowledge_left"].as_u64().unwrap_or(0) as usize
    );
    if !changed.is_empty() {
        s.push_str(&format!(
            "\nИзменены: {}",
            capped_list(changed, CODE_LIST_MD, 0, ", ", impact_sym)
        ));
    }
    if !removed.is_empty() {
        s.push_str(&format!(
            "\nУдалены: {}",
            capped_list(removed, CODE_LIST_MD, 0, ", ", impact_sym)
        ));
    }
    if !consumers.is_empty() {
        s.push_str(&format!(
            "\nПотребители (1 шаг): {}",
            capped_list(consumers, CODE_LIST_MD, 0, "; ", consumer_line)
        ));
    }
    if !paths.is_empty() {
        s.push_str(&format!(
            "\nБез хэшей символов (все знания о пути): {}",
            capped_list(paths, CODE_LIST_MD, 0, ", ", |p| p
                .as_str()
                .unwrap_or("?")
                .to_string())
        ));
    }
    s.push_str(&knowledge_md(v, "Знания — перепроверить"));
    s.push_str(&warnings_md(v));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_short_and_names_unique() {
        let defs = definitions();
        assert_eq!(defs.len(), 11);
        for t in defs {
            let d = t.description.as_deref().unwrap();
            assert!(
                d.chars().count() <= 300,
                "{}: {}",
                t.name,
                d.chars().count()
            );
            assert_eq!(
                ToolName::parse(&t.name).map(ToolName::as_str),
                Some(&*t.name)
            );
        }
    }

    /// Строки `description` схемы `v` с путями (M6.6 §8): `properties`, `items` (схема или
    /// массив схем), `oneOf`/`anyOf`/`allOf`, `if`/`then`/`else`, `additionalProperties` и
    /// прочие вложенные объекты — всё, где может лежать описание.
    fn descriptions(v: &Value, path: &str, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    match (k.as_str(), x) {
                        ("description", Value::String(d)) => out.push((path.into(), d.clone())),
                        _ => descriptions(x, &format!("{path}.{k}"), out),
                    }
                }
            }
            Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    descriptions(x, &format!("{path}[{i}]"), out);
                }
            }
            _ => {}
        }
    }

    /// Предел описаний (§13.1, M6.6 §8): у **всех** 11 инструментов каждое описание схемы
    /// аргументов на любой глубине — не длиннее 300 символов.
    #[test]
    fn all_schema_descriptions_under_300() {
        let defs = definitions();
        assert_eq!(defs.len(), 11);
        let mut seen = 0;
        for t in defs {
            let mut all = Vec::new();
            descriptions(&Value::Object((*t.input_schema).clone()), &t.name, &mut all);
            seen += all.len();
            for (path, d) in all {
                let n = d.chars().count();
                assert!(n <= 300, "{path}: {n} символов");
            }
        }
        // обход дошёл до вложенных схем (items.properties, properties.*.properties)
        let mut nested = Vec::new();
        descriptions(&ToolName::Read.schema(), "memory_read", &mut nested);
        assert!(
            nested
                .iter()
                .any(|(p, _)| p == "memory_read.properties.items.items.properties.focus"),
            "{nested:?}"
        );
        assert!(seen > 80, "описаний {seen}");
    }

    /// Показ дерева (M6.6 §9, 16б): у папки, чьи дети есть в выдаче, L0 (свёртка детей) не
    /// печатается; у папки на границе глубины — первая строка свёртки и «(+K)».
    #[test]
    fn tree_md_folder_l0_only_at_depth_boundary() {
        let v = json!({"space": {"name": "knowledge"}, "items": [
            {"id": "1", "path": "a", "kind": "folder", "l0": "b: про b\nc: про c"},
            {"id": "2", "path": "a/b", "kind": "note", "current_rev": 2, "l0": "про b"},
            {"id": "3", "path": "a/c", "kind": "folder", "l0": "x: про x\ny/: про y\nz"},
            {"id": "4", "path": "d", "kind": "folder", "l0": "e: про e"},
            {"id": "5", "path": "f", "kind": "folder", "l0": null},
        ]});
        assert_eq!(
            tree_md(&v, ""),
            "knowledge:/ — узлов 5\n\
             - n:1 a/\n  \
               - n:2 a/b rev2 · про b\n  \
               - n:3 a/c/ · x: про x (+2)\n\
             - n:4 d/ · e: про e\n\
             - n:5 f/"
        );
        // поддерево: отступ — от base, папка «a» в выдачу не входит
        let v = json!({"space": {"name": "rules"}, "items": [
            {"id": "3", "path": "a/c", "kind": "folder", "l0": "x: про x"},
            {"id": "6", "path": "a/c/x", "kind": "note", "current_rev": 1, "l0": "про x"},
        ]});
        assert_eq!(
            tree_md(&v, "a"),
            "rules:/a — узлов 2\n- n:3 a/c/\n  - n:6 a/c/x rev1 · про x"
        );
    }

    #[test]
    fn tokens_line_appended_once() {
        let s = with_tokens("### n:1 a\nтекст\n~12 tok\n".into());
        assert!(s.ends_with("~12 tok\n"), "{s}");
        let s = with_tokens("Ничего не найдено.".into());
        let last = s.rsplit('\n').next().unwrap();
        assert!(last.starts_with('~') && last.ends_with(" tok"), "{s}");
    }

    /// Буквы ссылок M4.5 (`t:` term, `k:` task, `q:` question) — как `i:|c:|r:|e:`
    /// (спецификация M4.5 §1.3); строка записи печатает букву своего вида.
    #[test]
    fn entry_ref_letters() {
        for p in ["i", "c", "r", "t", "k", "q", "p", "w", "e", "entry"] {
            assert_eq!(entry_id(&format!("{p}:01ABC")), "01ABC", "{p}");
        }
        for p in ["i", "c", "r", "t", "k", "q", "p", "w"] {
            assert_eq!(graph_ref(&format!("{p}:01ABC")), "e:01ABC", "{p}");
        }
        assert_eq!(graph_ref("e:01ABC"), "e:01ABC");
        assert_eq!(graph_ref("knowledge:/a"), "knowledge:/a");
        for (kind, letter) in [
            ("term", "t"),
            ("task", "k"),
            ("question", "q"),
            ("insight", "i"),
            ("report", "p"),
            ("idea", "w"),
        ] {
            let line = entry_line(&json!({"id": "01ABC", "kind": kind, "title": "x", "rev": 1}));
            assert!(
                line.starts_with(&format!("{letter}:01ABC {kind}")),
                "{line}"
            );
        }
        assert!(entry_line(&json!({"id": "01ABC", "kind": "?", "rev": 1})).starts_with("e:01ABC"));
    }

    /// Строка итога разбора (M6.5 §5): подпись статуса и исход, задача — только при её наличии,
    /// пометка повтора; подписи всех статусов идеи (§4), незнакомый — как есть.
    #[test]
    fn review_outcome_line() {
        let v = json!({"entry": {"id": "01A", "status": "accepted",
                                 "data": {"review": {"outcome": "plan"}}},
                       "task": {"id": "01T"}, "replay": false});
        assert_eq!(
            review_outcome(&v),
            "Идея w:01A: В плане · разбор plan → задача k:01T"
        );
        let mut again = v.clone();
        again["replay"] = json!(true);
        assert_eq!(
            review_outcome(&again),
            "Идея w:01A: В плане · разбор plan → задача k:01T · повтор (записано ранее)"
        );
        for (status, outcome, label) in [
            ("returned", "return", "На доработку"),
            ("declined", "decline", "Отклонена"),
            ("done", "done", "Сделано"),
        ] {
            let v = json!({"entry": {"id": "01B", "status": status,
                                     "data": {"review": {"outcome": outcome}}},
                           "replay": false});
            assert_eq!(
                review_outcome(&v),
                format!("Идея w:01B: {label} · разбор {outcome}")
            );
        }
        for (s, label) in [
            ("new", "Непросмотрено"),
            ("deferred", "Отложена"),
            ("proposed", "Предложена"),
            ("archived", "archived"),
        ] {
            assert_eq!(idea_status_label(s), label);
        }
        // решение M5.7 — прежняя строка со значением статуса
        let v = json!({"entry": {"id": "01C", "status": "accepted"}, "task": {"id": "01T"}});
        assert_eq!(idea_outcome(&v), "Идея w:01C: accepted → задача k:01T");
    }

    /// M8.10 §17.2: `scope` и `filters` `memory_search` — поля с типами (перечни — из REST),
    /// `additionalProperties` открыт; у `memory_cache_put` — прежняя ссылка на `memory_search`
    /// **[решение исполнителя M8.10]**; прирост `tools/list` против прежних описаний — не больше
    /// 300 токенов (`count_tokens`: bge-m3 — 102 → 394, оценка без модели — 102 → 357).
    #[test]
    fn scope_filters_schema_typed() {
        let search = ToolName::Search.schema();
        let p = &search["properties"];
        assert_eq!(p["scope"], scope_schema());
        assert_eq!(p["filters"], filters_schema());
        let s = &p["scope"]["properties"];
        for k in SCOPE_BOOLS {
            assert_eq!(s[k]["type"], "boolean", "{k}");
        }
        for k in ["solution", "path_prefix", "area"] {
            assert_eq!(s[k]["type"], "string", "{k}");
        }
        assert_eq!(
            s["solution"]["description"],
            "GUID решения; по умолчанию — текущее, поле не нужно"
        );
        let f = &p["filters"]["properties"];
        for k in ["kinds", "status", "certainty", "insight_kinds"] {
            assert_eq!(f[k]["type"], "array", "{k}");
        }
        assert_eq!(
            f["kinds"]["items"]["enum"],
            json!(crate::api::search::KINDS)
        );
        assert_eq!(
            f["insight_kinds"]["items"]["enum"],
            json!(crate::api::insights::INSIGHT_KINDS)
        );
        assert_eq!(
            f["certainty"]["items"]["enum"],
            json!(["axiom", "theorem", "hypothesis"])
        );
        assert_eq!(f["status"]["items"]["type"], "string");
        assert_eq!(f["decided_by"]["enum"], json!(["human", "agent"]));
        assert_eq!(f["file"]["type"], "string");
        for k in ["scope", "filters"] {
            assert_eq!(p[k]["type"], "object", "{k}");
            assert!(p[k].get("additionalProperties").is_none(), "{k}");
        }
        // прирост `tools/list`: прежние описания полей против схем
        let before = json!({
            "scope": {"type": "object", "description":
                "solution, include_knowledge, include_rules, all_solutions, path_prefix, area"},
            "filters": {"type": "object", "description":
                "kinds, status, certainty, insight_kinds (виды insight: gotcha, failure, \
                 experiment…), decided_by, file (путь файла)"},
        });
        let after = json!({"scope": p["scope"], "filters": p["filters"]});
        let n = |v: &Value| zam_store::count_tokens(&v.to_string());
        let grow = n(&after).saturating_sub(n(&before));
        assert!(grow <= 300, "прирост tools/list {grow} токенов");
        let put = ToolName::CachePut.schema();
        for k in ["scope", "filters"] {
            assert_eq!(
                put["properties"][k],
                json!({"type": "object", "description": "как у memory_search"}),
                "{k}"
            );
        }
    }

    /// Текст ошибки аргументов [`scope_filters`].
    fn sf_err(args: Value) -> String {
        let Value::Object(o) = args else {
            unreachable!()
        };
        match scope_filters(&o) {
            Err(Fail::Invalid(m)) => m,
            Err(_) => panic!("не Fail::Invalid"),
            Ok(v) => panic!("принято: {v:?}"),
        }
    }

    /// M8.10 §17.2: приведение `"true" | "false"` и строки-списка, ошибки с путём поля,
    /// неизвестные поля и `null` — как есть.
    #[test]
    fn scope_filters_coerce_and_name_field() {
        let Value::Object(o) = json!({
            "scope": {"include_knowledge": "true", "include_rules": " false ", "all_solutions": true,
                      "spaces": ["knowledge"], "area": null, "solution": G},
            "filters": {"kinds": "insight", "status": ["active"], "certainty": null,
                        "decided_by": "human", "extra": 1},
        }) else {
            unreachable!()
        };
        let (scope, filters) = scope_filters(&o).unwrap_or_else(|_| panic!("отказ"));
        assert_eq!(
            scope,
            Some(
                json!({"include_knowledge": true, "include_rules": false, "all_solutions": true,
                        "spaces": ["knowledge"], "area": null, "solution": G})
            )
        );
        assert_eq!(
            filters,
            Some(
                json!({"kinds": ["insight"], "status": ["active"], "certainty": null,
                        "decided_by": "human", "extra": 1})
            )
        );
        assert!(matches!(
            scope_filters(&JsonObject::new()),
            Ok((None, None))
        ));
        assert_eq!(
            sf_err(json!({"scope": {"include_knowledge": "yes"}})),
            "scope.include_knowledge: ожидается true или false"
        );
        assert_eq!(
            sf_err(json!({"scope": {"all_solutions": 1}})),
            "scope.all_solutions: ожидается true или false"
        );
        assert_eq!(
            sf_err(json!({"filters": {"kinds": [1]}})),
            "filters.kinds: список строк, например [\"insight\"]"
        );
        assert_eq!(
            sf_err(json!({"filters": {"certainty": {"a": 1}}})),
            "filters.certainty: список строк, например [\"theorem\"]"
        );
        for solution in [json!("TheLes"), json!(true)] {
            assert_eq!(
                sf_err(json!({"scope": {"solution": solution}})),
                "scope.solution — GUID решения, не имя; текущее решение — без поля"
            );
        }
        assert_eq!(sf_err(json!({"scope": "все"})), "scope: объект {…}");
    }

    /// Решение для [`scope_filters_coerce_and_name_field`].
    const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e77";

    /// M8.10 §17.1: ссылка в тексте 428 — как её передал агент; голый id и `entry:` — `e:`.
    #[test]
    fn rev_required_names_ref() {
        assert_eq!(entry_ref_arg("i:01ABC"), "i:01ABC");
        assert_eq!(entry_ref_arg(" k:01ABC "), "k:01ABC");
        assert_eq!(entry_ref_arg("01ABC"), "e:01ABC");
        assert_eq!(entry_ref_arg("entry:01ABC"), "e:01ABC");
        assert_eq!(entry_ref_arg("e:01ABC"), "e:01ABC");
        assert_eq!(
            rev_required("i:01ABC"),
            "нужен rev — номер текущей ревизии i:01ABC: memory_read i:01ABC (поле rev) и повтор \
             с rev"
        );
    }

    #[test]
    fn refs_normalized() {
        assert_eq!(entry_id("i:01ABC"), "01ABC");
        assert_eq!(entry_id(" 01ABC "), "01ABC");
        assert_eq!(graph_ref("i:01ABC"), "e:01ABC");
        assert_eq!(graph_ref("n:01ABC"), "n:01ABC");
        assert_eq!(graph_ref("[[Имя]]"), "[[Имя]]");
        assert_eq!(
            enc("Папка/Заметка 1"),
            "%D0%9F%D0%B0%D0%BF%D0%BA%D0%B0%2F%D0%97%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B0%201"
        );
    }
}
