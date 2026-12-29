//! Проактивное вспоминание `POST /recall` (§10.3, §12; задача 8 M4) — подсказки хукам агента
//! (задача 10) и инструменту MCP `memory_recall` (задача 9).
//!
//! ```text
//! POST /recall {event, session_id?, solution?, area?, prompt?, error?, tool?, budget_tokens?,
//!               agent_block_version?, task?, parent_id?, timeout_ms?, limit?, rules_in_budget?,
//!               defer?, ack?, local_sessions?}
//!   → 200 {text, items: [{id, kind, title, certainty, reason, age_days?}], tokens,
//!          rules_tokens, project_rules_tokens, timings, warnings, hooks?, ideas?, holdout?,
//!          agent_block?, defer_seen?}
//! ```
//!
//! - **показ по факту доставки** (M8.10 §4.2, признак `recall_defer_ack`, подмодуль
//!   [`defer_ack`]): `post_tool` с `defer: true` и сессией (у прочих событий и без сессии поле
//!   молча не действует, Ruling F17) — `session_seen` и `usage` при выдаче не пишутся (касание и
//!   `session_tokens` — как обычно), ответ с отметками несёт токен `defer_seen`; `ack:
//!   ["<токен>", …]` любого события (больше 32 — последние 32) — отметки подтверждённых показов
//!   в эпоху сессии до новой эпохи этого запроса, до отбора подсказок; токен подписан ключом
//!   процесса и засчитывается один раз, цели — только в области запроса;
//! - **живость по процессу агента** (M8.10 §7 п. 6, признак `snapshot_local_live`):
//!   `local_sessions: {live: [id…], gone: [id…]}` у `session_start` (любой `source`; у прочих
//!   событий молча не действует) — свидетельство клиента той же машины (`local_evidence`; не
//!   нужен ни раздел снимка, ни «Прошлая работа» — не читается): принимаются первые
//!   [`LOCAL_SESSIONS_MAX`] (16) id (`live`, затем `gone`, повторы — по первому) сессий
//!   пользователя запроса в решении запроса, прочее молча отбрасывается. `live` — сессия жива при
//!   любом молчании (раздела «Последнее известное состояние» о ней нет, подпись «идёт»), `gone` —
//!   оборвана сразу, без правила 10 мин; действует на этот ответ, не хранится;
//! - **дисциплина задачи и протокол** (M8.7 §3.3, §5.2): у `session_start` (любой `source`) и
//!   `recovery` — первыми в `### Задачи` до [`STALE_TASK_LINES_MAX`] строк-действий
//!   [`stale_task_line`] о задачах сессии ([`zam_store::session_tasks`]) `in_progress`, чей
//!   `updated_at` раньше последнего обращения сессии до запроса больше чем на
//!   `recall.task_stale_min` (стойкость обязательных строк; раздел снимка строку такой задачи не
//!   повторяет); в пакете восстановления строка задачи сессии — с `(шаг от <YYYY-MM-DD HH:MM>
//!   UTC)`. Блок клиента устарел — напоминание [`block_outdated_line`] («скажи пользователю —
//!   нужен `zam init`») и раздел `### Действующий протокол (vN)` — текст действующего блока без
//!   заголовка, адреса и решения (резерв сверх бюджета, как Rules). Ответ `session_start` и
//!   `recovery` несёт `agent_block: {current, outdated}` — версию блока сервера и признак
//!   устаревшего блока клиента (для `systemMessage` хука, §4.5);
//!
//! - `text` — готовый Markdown для `additionalContext`; пусто — тишина. Каждая подсказка — строка
//!   `ZeroAIMemory: <заголовок> [<вид>·<cert>] i:<id>` (M6 §4.3; у заметки — `n:<id>`, у
//!   changelog — `c:<id>`), под ней с отступом может идти пояснение (L1 правила, фрагмент).
//!   `items` — показанные подсказки по порядку: `id` — та же ссылка, `kind` — `insight`,
//!   `changelog`, `note` или `folder`, `reason` — откуда подсказка (`rules`, `project_rules`,
//!   `solution`, `gotcha`, `failure`, `revisit`, `changelog`, `search`, `error_regex`,
//!   `error_fts`; у идей — `idea` и `idea_review`),
//!   `age_days` — возраст записи в сутках (M4.5 §7; нет у строк окружения, файлов, терминов и
//!   триггеров `error_regex`: время там неизвестно); `tokens` — размер `text` (счётчик
//!   выдачи), `rules_tokens` — размер раздела-резерва Rules (M6 §8, §17 п. 3; 0 — резерва нет),
//!   `project_rules_tokens` — размер раздела-резерва `### Правила проекта` (M9.1, правила
//!   проекта §6.4; 0 — резерва нет), `timings {collect_ms, record_ms, total_ms}`;
//! - **контрольная группа A/B** (M6 §12): сессия с `holdout` (своим, родителя `parent_id`
//!   строки сессии или `parent_id` тела — [`zam_store::session_holdout`]) получает у хуков
//!   пустой `text`, `items: []`, `tokens: 0` и поле `holdout: true`; сбор идёт как обычно (время
//!   ответа сравнимо с основной группой), показ не отмечается (`session_seen`, `usage`), учёт —
//!   вызов события с 0 токенов. Вызов из MCP (агент зовёт сам) — как обычно;
//! - **учёт выданного** (M4.5 §9.5): непустой `text` прибавляется к `session_tokens` сессии —
//!   событие `session_start`, `recovery` (и `session_start` после `compact | resume`),
//!   `prompt`, `post_tool` или `brief`, `calls + 1`, `tokens + tokens` ответа — в той же
//!   транзакции, что `session_seen` (без лишней синхронизации диска); резерв Rules — отдельной
//!   строкой `rules` (M6 §8, §17 п. 3: `calls + 1`, `tokens + rules_tokens`), резерв правил
//!   проекта — строкой `project_rules` ([`PROJECT_RULES_TOKEN_EVENT`], M9.1, правила проекта
//!   §6.4: `tokens + project_rules_tokens`), событие — без обоих;
//!   вызов из MCP считает инструмент (`mcp`); `record: false`, нет сессии или вышел срок учёта —
//!   без прибавки;
//! - **Rules в бюджете** (M7.6 §9.3 п. 2, CR-22, признак `recall_m76`): `rules_in_budget: true`
//!   у `session_start` и `recovery` (у прочих событий — 400) — раздел Rules и строка карты кода —
//!   разделы бюджета `budget_tokens` и предела `output_limit` на своём месте в порядке разделов
//!   (задачи, ответы, идеи — раньше); не влезают — у правил с конца приоритета L1 → L0, затем
//!   правила снимаются с конца со строкой «не показано — правил: N» (`pack_rules_in_budget`);
//!   `rules_tokens: 0`. Без поля — резерв, как ниже. Раздел `### Правила проекта` — так же, вместе
//!   с Rules, `project_rules_tokens: 0`;
//! - **правила проекта** (M9.1, правила проекта §6, признак `project_rules`): раздел
//!   `SECTION_PROJECT_RULES` со строкой `PROJECT_RULES_NOTE` под заголовком — сразу за
//!   `### Правила` в дайджесте, пакете восстановления (резерв сверх бюджета, как Rules) и `brief`
//!   (строки L0 в бюджете). Правила — живые заметки каталога `rules/` решения запроса
//!   ([`zam_store::project_rule_notes`]; участнику — из базы владельца); строка правила — путь без
//!   `rules/`, `reason: project_rules`; пределы — те же `rules_max` и предел токенов раздела
//!   пользователя, отдельно от Rules, сверх них — `project_rules_hidden_line`. Под пределом
//!   канала правила обоих разделов сокращаются по общему приоритету (`joint_ranks`). Без правил
//!   проекта раздела нет. Каталог `rules/` в `### Решение` не входит;
//! - **родитель в `brief`** (M7.6 §9.3 п. 3, CR-23): `parent_id` с явной сессией запроса, не
//!   равной ему, — родитель строки сессии, если его ещё нет (пишет касание учёта,
//!   `brief_parent`); записанный другой не меняется (DEBUG), ответ прежний;
//! - **режим идей** (M7.6 §9.3 п. 6, CR-26): ответ `session_start` (и с `record: false`) — поле
//!   `ideas: {mode}` (`review | propose`, режим владельца базы решения запроса —
//!   `solution_ideas_mode`);
//! - **`session_start`** — дайджест: Rules — **резерв сверх бюджета** (M6 §8: все заметки до
//!   [`RULES_MAX`], текст каждой до [`RULE_L1_TOKENS`], длиннее — с «…», не вытесняются),
//!   остальное — не больше `budget_tokens` (по умолчанию `recall.digest_tokens` = 1500) по
//!   приоритету — порядку разделов (уведомления, задачи, ответы и идеи — первыми, их не
//!   вытесняют индексы; проверка — `budget_cap`, M6 §4.2); детерминирован (M6 §8: порядок не
//!   зависит от `usage` и показов других сессий, окна — от начала суток UTC, в тексте нет
//!   возраста): напоминание об устаревшем блоке инструкции (`agent_block_version` меньше версии
//!   сервера [`crate::agent_setup::current_version`] — `max(AGENT_BLOCK_VERSION, версия шаблонов)`;
//!   с M8.7 — и раздел действующего протокола, см. выше), ожидающие запросы доступа к решениям
//!   пользователя (`access_requests_pending`), `### Задачи` (M4.5 §3: задачи `in_progress` и
//!   `blocked` решения и Knowledge и `open` с живым захватом `claim` (задача 8a), до
//!   `recall.digest_entries` (5), захваченные сессией запроса — первыми, затем `in_progress` и
//!   `blocked`, затем `open`, захваченные другими; внутри — недавно менявшиеся; строка `[<статус>]
//!   <заголовок> — далее: … — k:<id>`, у `open` — `[open · захвачена этой сессией]` или `[open ·
//!   захвачена другой сессией]`, у `blocked` — ещё ` — блокер: …`; `reason: task`; за ними — строка
//!   `Открыто задач: N — «…», «…», «…»` (M6.6 §4.2: `N` — все живые `open` решения и Knowledge, до
//!   [`OPEN_TASKS_TITLES`] заголовков незахваченных, `priority`, затем новые; не подсказка записи;
//!   раздел появляется и без строк задач; снимается пределом канала раньше обязательных строк),
//!   `### Ответы человека` (M4.5 §4: вопросы, отвеченные за [`ANSWERS_DAYS`] суток от начала
//!   текущих суток UTC и ещё не показанные этой сессии — `session_seen`; строка `ZeroAIMemory:
//!   ответ на «<вопрос>»: <ответ> — q:<id> → i:<решение>`, `reason: answer`) и `### Открытые
//!   вопросы` (`N открытых: «…», «…», «…»`, до [`OPEN_QUESTIONS_TITLES`] заголовков, не подсказка
//!   записи), `### Окружение` (M4.5 §8: до [`ENVIRONMENT_MAX`] записей Vault `host`/`environment`,
//!   `<имя> — <purpose>; <address>; ограничения: … — v:<id>`, части — без хвостовых `.`, `;`, `,`
//!   (M6.6 §4.3); без учёта показа; в `recovery` и `brief` нет), Rules (текст каждой заметки, до
//!   [`RULES_MAX`] заметок, текст — до [`RULE_L1_TOKENS`] токенов), «L1 решения» — корневые узлы
//!   пространства решения, строка на корень — путь и L0 до [`SOLUTION_ROOT_L0_TOKENS`] (до
//!   [`SOLUTION_ROOT_MAX`]; M7.5 §8.9 п. 1: корневые заметки — раньше папок, срезанные — строка
//!   [`solution_roots_more`] последней в разделе), действующие (`active`) `gotcha`/`failure`
//!   решения и Knowledge (M6.6 §4.1: ловушки решения — первыми, одно место из
//!   `recall.digest_entries` — самой новой ловушке Knowledge, [`DIGEST_KNOWLEDGE_TRAPS`]; внутри
//!   области — новые первыми; строка — заголовок, без фрагмента), записи `revisit` и последние
//!   записи changelog решения — индексы `<ссылка> «<заголовок>» · Nt` (M6 §8; разделов — до
//!   `recall.digest_entries`); сразу после правил — строка `Словарь: N терминов — memory_search
//!   kinds=[term]` (N > 0, термины решения и Knowledge; слово согласовано с числом — «1 термин»,
//!   «74 термина») и строка `Проверенные команды: <путь> (проверено <verified_at>)[; …]` — до
//!   [`VERIFIED_COMMANDS_MAX`] заметок пространства решения с `verified_at`, новые проверки первыми
//!   (M4.5 §7, решение владельца 2026-10-28), за ней — строка карты кода решения (M5.6 §10,
//!   [`super::code::code_line`]: размер, дата снимка UTC, центральные символы; ≤ 80 токенов; нет
//!   карты или `code.enabled = false` — строки нет; у хуков (`session_start` и запрос с полем
//!   `code_map`) её гасят и `hooks.code_map`, и `code_map: false` клиента; так же в пакете
//!   восстановления), при `recall.digest_code_map_tokens > 0` — мини-карта `### Карта кода`
//!   (центральные символы в пределах ключа; по умолчанию 0 — нет). Ответ несёт `hooks:
//!   {session_start, prompt, pre_tool, post_tool, checkpoint, subagent_start, file_context,
//!   session_journal, recovery}` — настройки типов подсказок пользователя `hooks.<тип>` (R5,
//!   [`super::user_settings`], задача 13). Тип запроса выключен у пользователя на сервере — пустой
//!   `text` без сбора и без учёта показа (`session_seen`, `usage`; сессия касается), у
//!   `session_start` — с `hooks` (N4); у `recovery` и `brief` гейта нет;
//! - **`prompt`** — поиск `mode=brief` (без реранка, без кэша выжимок, `skip_seen: false`) по
//!   первым 512 символам `prompt` в Knowledge, Rules и решении; из выдачи — только insight,
//!   заметки Rules и правила проекта (заметки решения под `rules/`, строка «правило проекта …»,
//!   `reason: project_rules`) с баллом ≥ `recall.prompt_min_score` (0,6; поиск только FTS —
//!   `recall.prompt_min_score_fts`, M6 §9), не больше [`PROMPT_MAX`];
//!   перед ними — до [`TERM_HINTS_MAX`] строк словаря (M4.5): имя или псевдоним действующего
//!   термина решения и Knowledge в первых 512 символах `prompt` —
//!   `ZeroAIMemory: термин «<имя>» — <определение> t:<id>`, `reason: glossary`, каждый термин
//!   раз за сессию (`session_seen`); словарь — из кэша [`crate::glossary::GlossaryCache`]; за
//!   подсказками поиска — до [`TASK_HINTS_MAX`] подсказки-задачи (M6.6 §3.4: заголовок открытой
//!   задачи решения или Knowledge покрыт промптом — `ZeroAIMemory: задача «…» [<статус>] k:<id>`,
//!   `reason: task`). Тишина (M6.6 §3): пересланное сообщение агента
//!   ([`zam_core::text::is_relayed_message`]) — без строк словаря; запрос без предметных слов
//!   ([`zam_search::recall::subject_terms`] пуст: «согласен», «продолжай») — только строки
//!   словаря; короткий запрос (до [`PROMPT_SHORT_WORDS`] предметных слов) — подсказка поиска
//!   только с лексическим совпадением (канал `fts`, `alias` или `trigram`). Последней — строка
//!   очереди разбора идей (M6.6 §3.5, режим `review` ниже) — и к запросу без предметных слов.
//!   Подробно — подмодуль `prompt`;
//! - **идеи** (M5.7 §6; `[ideas] proactive` сервера и `ideas.proactive` пользователя): в
//!   дайджесте `session_start` — раздел `### Идеи` сразу после строки открытых вопросов
//!   (`digest_ideas`: строка-указание и до `ideas.digest_max` строк
//!   `ZeroAIMemory: идея «…» [<priority>] — w:<id>`, `reason: idea`; только пространство
//!   решения и только первый `session_start` сессии; нет в `recovery` и `brief`); к `prompt` —
//!   до `ideas.prompt_max` строк отдельного лёгкого поиска идей после основного
//!   (`prompt_ideas`; общие идеи Knowledge — `knowledge_ideas_related`; лёгкий поиск —
//!   `idea_light_search`, M6 §16: каналы FTS до `max(4 × top_k, 20)`, без сниппетов; слова
//!   запроса на стоп-основу [`IDEA_STOP_STEMS`] идею не подтверждают). Кандидаты —
//!   [`zam_store::idea_candidate`]: «от агента», `proposed`, `declined`, `done`, `deferred` до
//!   `horizon` и `accepted` с живой задачей не предлагаются никогда; `accepted` со снятой или
//!   удалённой задачей (§16) — после `new`/`deferred`, строка с пометкой «задача снята|удалена,
//!   можно предложить вернуть»; показ — `session_seen`, раз за сессию;
//! - **режим идей `review`** (M6.5 §7; `ideas.mode` владельца базы решения — в общем решении
//!   его, а не участника; по умолчанию `[ideas] default_mode` = `review`, `propose` — всё как в
//!   M5.7 выше): на месте `### Идеи` — раздел [`SECTION_IDEAS_REVIEW`] со строкой
//!   «Непросмотренных идей: N…» ([`IDEAS_REVIEW_HINT`]) и до `ideas.digest_max` строк: очередь
//!   разбора [`zam_store::review_queue`] (идеи человека `new`, `high` первыми, затем самые старые;
//!   `reason: idea_review`), за ней кандидаты предложения M5.7 (`deferred` с наступившим
//!   `horizon`, `accepted` со снятой задачей) с указанием `action=propose` в строке; очереди нет —
//!   раздел M5.7 из них одних. Подсказка к `prompt` у идеи решения `new` — «к задаче подходит
//!   идея на разбор w:`<id>`» (`reason: idea_review`); у владельца базы решения ответ `prompt`
//!   несёт и строку очереди разбора (M6.6 §3.5; одна на очередь — M7.1 §4.5 п. 1):
//!   [`REVIEW_QUEUE_LINE`] — число идей очереди и заголовок первой, раз за эпоху сессии (раздел
//!   очереди дайджеста той же эпохи — тоже показ; отметка — `session_seen` с частью
//!   [`zam_store::REVIEW_QUEUE_PART`] и числом идей) и ещё раз, когда после показа в очереди
//!   появилась идея (`ideas::review_queue_line`); без зависимости от близости к запросу;
//!   очередь читается до поиска. Строка плана [`PLAN_LINE`] — сразу за
//!   задачами дайджеста и пакета восстановления: пункты плана из идей (задачи `open |
//!   in_progress | blocked` с ребром `derived_from` на идею) и следующий — только `open`, по
//!   `data.priority`, затем самый старый ([`zam_store::planned_from_ideas`]; открытых нет —
//!   [`PLAN_LINE_NO_NEXT`] без «следующая»); нет пунктов — строки нет. Идеи
//!   выключены (`ideas.proactive`) — ни раздела, ни подсказок, ни строки плана;
//! - **пакет разбора идей `idea_review`** (M6.5 §7; MCP `memory_recall`, `zam idea queue`;
//!   явный вызов: без гейта `hooks.<тип>` и `ideas.proactive`, без контрольной группы A/B, не
//!   фильтруется показанным, показ отмечается, `usage.source = agent`): до `limit` (1..=
//!   [`IDEA_REVIEW_LIMIT_MAX`], по умолчанию [`IDEA_REVIEW_LIMIT`]) идей очереди — заголовок,
//!   приоритет, тело, история (прежние разборы и доводы человека), до
//!   [`IDEA_REVIEW_SIMILAR_MAX`] похожих записей решения и строка шагов разбора
//!   (`review_pack`); бюджет — `budget_tokens` или [`IDEA_REVIEW_BUDGET`], срок по умолчанию —
//!   `max(recall.max_timeout_ms, recall.timeout_ms)`; в конце — «Показано идей на разбор: k из
//!   N.» и, если идеи не вошли в бюджет, строка «не показано — идей на разбор: M (…)»; режим
//!   `propose`, нет права записи, нет решения или пустая очередь — одна строка-уведомление
//!   (решение передано, но его нет в области, — «нет доступа» или «не зарегистрировано», M6.6
//!   §5.2);
//! - **`post_tool`** — ошибка инструмента: совпадения `error_regex` действующих триггеров
//!   insight решения и Knowledge (по первым [`ERROR_SCAN_MAX`] байтам `error`; триггер с
//!   `tools` — только для этих инструментов, если `tool` задан), затем FTS по insight по
//!   нормализованной ошибке ([`normalize_error`]; первая строка `Exit code <N>` агента снята —
//!   [`strip_exit_header`], M7.1 §4.6 п. 3): строгий запрос (все слова) — как есть,
//!   ослабленный (любое слово) — если запись покрывает достаточно **предметных** слов ошибки
//!   ([`CoverageQuery::subject`], правило `recall.post_tool_coverage`, M6 §9 и M7.1 §4.6 п. 3:
//!   без фразы «No such file or directory», имён каталогов из команды `path_words` и частых в
//!   insight области слов — `subject_cover`; одного совпадения кода ошибки достаточно). При
//!   `recall.post_tool_diag_words` (M7.5 §8.3 п. 4) покрытие — только по словам строк-диагностик
//!   ([`diagnostic_lines`]), если они есть, и к строгой выдаче (после неё, до ослабленной)
//!   присоединяются записи, найденные по коду ошибки ([`is_error_code`]) целиком. Не больше
//!   [`POST_TOOL_MAX`]; строка — «ZeroAIMemory: эта ошибка уже разбиралась: …»;
//! - **без повторов**: подсказка `prompt` показывается не больше раза за сессию — по
//!   `session_seen` с частью [`RECALL_PART`] (любая ревизия). Дайджест `session_start` не
//!   фильтруется (после `/compact` и `resume` Claude Code шлёт тот же `session_id`, а контекст
//!   агента потерян), `post_tool` выдаёт подсказку при каждой ошибке; их показы тоже
//!   отмечаются — `prompt` их уже не повторит. Показанное отмечается в `session_seen` базы
//!   пользователя запроса (касание сессии и отметка — одна транзакция), каждый показ —
//!   `usage(recall_shown, <событие>)` в базе цели (у общего решения — владельца). Сессия —
//!   `session_id` или `X-Zam-Session`; без неё подсказки выдаются без учёта повторов и без
//!   `session_seen` **[решение исполнителя]** (MCP без сессии); некорректный id — 400. Сбой учёта —
//!   WARN, ответ не портится;
//! - **область** — как у поиска ([`resolve_targets`]): личная база (Knowledge, Rules, своё
//!   решение) и база владельца доступного чужого решения (только пространство решения). Human
//!   и чужой Knowledge не подмешиваются никогда; решение без доступа исключается с
//!   `warnings: ["solution access pending|rejected|revoked"]`, недоступная база владельца —
//!   `solution unavailable`. Решение — `solution` тела (не GUID — 400) или `X-Zam-Solution`;
//!   решение вне области ограниченного токена — 403 `/problems/token-scope` (M8.2 §1.4: хук
//!   `session-start` называет агенту нужный токен; любое событие — проект сессии один)
//!   **[решение исполнителя M8.2]**, Knowledge и чужие решения вне области — молча без них;
//! - **срок сбора**: у хука без поля `timeout_ms` (старый клиент) — бюджет сервера
//!   `recall.timeout_ms` (2000), у явного вызова — `max(recall.max_timeout_ms, recall.timeout_ms)`
//!   (по умолчанию 30 000; `collect_timeout`, M6.6 §5.1; M8.9 T11 — срок щедрый, результат не
//!   теряется из-за него). Хук — запрос без происхождения MCP с событием `session_start | prompt |
//!   post_tool` или с полем `code_map` (хуки `session-start`, `subagent-start`); явные — MCP
//!   (все события) и `recovery`, `brief`, `idea_review` из REST и `zam` без `code_map`. Шаги
//!   сбора идут до срока минус [`ACCOUNTING_RESERVE_MS`] (40 мс, не больше половины срока), по
//!   превышении отдаётся собранное и `warnings: ["recall timeout"]`; учёт показов — после сбора и
//!   только до полного срока: вышел — собранное отдаётся без `session_seen` и `usage`
//!   (`timings.record_ms: null`) и с тем же предупреждением. Поле тела `timeout_ms` (M6 §16 п. 19,
//!   CR-7) задаёт срок этого запроса вместо умолчания: 1..=`max(recall.max_timeout_ms,
//!   recall.timeout_ms)`, больше — урезается (M8.8.1), 0 — 400. Сбой внутреннего поиска `prompt` —
//!   тишина и `warnings: ["recall search failed"]`;
//! - `record: false` (по умолчанию `true`) — ответ без учёта: ни `session_seen`, ни `usage`,
//!   `timings.record_ms: null` (хук `session-start` с выключенным в клиенте дайджестом берёт
//!   только `hooks`; задача 10, fix round 2);
//! - **эпоха `session_seen`** (M6 §7.2): `session_start` с `source` `compact | resume | clear`
//!   и `event: recovery` начинают новую эпоху сессии ([`EPOCH_SOURCES`], `bump_epoch`) до сбора:
//!   выданное в прежних эпохах больше не считается показанным (повторы подсказок, ответы на
//!   вопросы), а показ этого ответа отмечается в новой. Не зависит от `record` и настроек
//!   подсказок: эпоха — состояние контекста агента. Показ идей — без эпохи: раздел `### Идеи` и
//!   подсказки-идеи `prompt` видят показ любой эпохи; кроме строки очереди разбора к `prompt`
//!   (M6.6 §3.5): она — по текущей эпохе и ревизии идеи, после сжатия голова очереди приходит
//!   снова (пакет восстановления раздела идей не несёт). Сбой — WARN, эпоха прежняя, и этот
//!   ответ ничего не прячет как показанное (фильтра повторов текущей эпохи нет): лучше
//!   повторить, чем потерять выданное до сжатия;
//! - **пакет восстановления** (M4.5 §9.2) — `event: recovery` (MCP, агенты без
//!   `SessionStart compact`) или `session_start` с `source` `compact | resume`: бюджет по
//!   умолчанию `recall.recovery_tokens` (2000), разделы по порядку — `### Задачи` (захваченные
//!   сессией первыми, строка открытых задач — как в дайджесте), `### Ответы человека` **без**
//!   фильтра `session_seen` (контекст агента
//!   потерян; показ всё равно отмечается), `### Решения` (действующие `decision` пространства
//!   решения за [`RECOVERY_DECISIONS_DAYS`] суток от начала текущих суток UTC, до
//!   `recall.digest_entries`, `reason: decision`), затем обычный дайджест в остатке бюджета
//!   (уведомления, открытые вопросы, словарь, …); Rules — резерв сверх бюджета, как в дайджесте.
//!   У `session_start` ключ пользователя `hooks.recovery` выключен — обычный дайджест,
//!   `hooks.session_start` выключен — тишина. `event: recovery` (MCP) от настроек подсказок
//!   хуков не зависит (§0, §10). `hooks` в ответе — только у `session_start`;
//! - **пакет под задачу `brief`** (M4.5 §9.4) — `task` (первые [`BRIEF_TASK_MAX_CHARS`]
//!   символов, длиннее — обрезка и `warnings: ["task truncated"]`), бюджет по умолчанию
//!   `recall.brief_tokens` (800); разделы: `### Правила` (L0 заметок Rules), `### Решения`
//!   (действующие `decision` с `axiom`/`theorem` по поиску `task`, до 3), `### Термины`
//!   (термины словаря в `task`, до 5, с определением), `### Ловушки` (действующие
//!   `gotcha`/`failure`, до 3: сначала решения, затем Knowledge, у которых совпал триггер
//!   `file_glob` с путём `task` или раздела «Код» либо `keyword` с текстом `task` — M7.5 §8.9
//!   п. 2, `trigger_traps`; затем — по поиску `task`), `### Файлы` (записи со ссылками на пути из
//!   `task` — индекс `file_refs` решения, до 3), `### Код` (M5.6 §10: символы карты с именами
//!   или `qual` из `task` — точные `qual` первыми, затем символы путей из `task`, до
//!   [`BRIEF_CODE_MAX`], строка `<путь>:<line> <kind> <sig или qual>`, бюджет раздела —
//!   `min(code.brief_tokens, остаток)`; у хука `subagent-start` (поле `code_map`) выключенный
//!   `hooks.code_map` или `code_map: false` — раздела нет, явный вызов не гасится; учёта показа
//!   нет). Без `task` — мини-дайджест: правила L0,
//!   ловушки решения и Knowledge (порядок дайджеста на [`BRIEF_ENTRIES_MAX`] мест), `### Задачи`
//!   (захваченные `parent_id` или сессией — первыми; без строки открытых задач).
//!   Поиск — `mode=brief`, балл ≥ `recall.prompt_min_score`. Повторы не отсекаются (у субагента
//!   свой контекст); показ учитывается (`usage.source = brief`), кроме записей раздела
//!   «Файлы» (ревизия неизвестна — `session_seen` не отмечается). От настроек подсказок хуков
//!   не зависит: хук `subagent-start` гейтится на клиенте. Последней строкой (после пустой) —
//!   порядок работы субагента [`BRIEF_HANDOFF_LINE`] (M8.8 §5, признак `subagent_handoff`): место
//!   под неё вычитается из бюджета и предела канала до упаковки, если она не дороже половины
//!   каждого; иначе она выводится, только если влезает (бюджет и предел важнее строки);
//! - неизвестные поля тела игнорируются (клиент хуков может быть новее); прочие `source` хука
//!   (`startup | clear | fork`) — обычный дайджест, `source` пишется в журнал DEBUG;
//! - `output_limit {unit: chars|bytes, max}` (ревью 8a M6, C1) — предел канала хука: весь
//!   `text` в нём (Rules — первыми, хвост их приоритета — L0, затем снимаются разделы с меньшим
//!   `keep`, правила — со строкой «не показано — правил: N»); хук без поля (есть `source` или
//!   `code_map`) — 7500 байт; `max` вне 1..=1 000 000 или иная единица — 400;
//! - `path_words` (M7.1 §4.6 п. 3, только `post_tool`) — имена каталогов из аргументов
//!   команды: не предмет ошибки, в покрытие не идут (первые `zam_core::shell::PATH_WORDS_MAX`);
//! - `budget_tokens` — 1..=200000 (иначе 400); `event` — `session_start | prompt | post_tool |
//!   recovery | brief | idea_review | work` (иначе 400; `pre_tool` — только локально в хуке,
//!   §10.3);
//! - **пакет внутренней работы `work`** (M7.3 §6.3 п. 3; MCP `memory_recall event=work`, `zam
//!   work next`; поля `kind?`, `budget_tokens?` 1..=20000) — свой путь
//!   (`super::works::package`): захват работы агента явной сессией и Markdown пакета, без
//!   подсказок, A/B и показов в `usage`; учёт — событие `work`. Строка работ дайджеста
//!   (`works_line`) — на первом `session_start` сессии, после строки идей.
//!
//! - **локальный препроцессинг** (M8.4, признак `preprocess`; подмодуль `deep`) — `deep: true`
//!   у `prompt` (у прочих событий — 400): при действующей настройке пользователя `preprocess.*`
//!   — справка из дословных выдержек вместо подсказок (отбор без модели и вердикт локальной
//!   модели; не ответила или не уложилась — детерминированный выбор; порог не пройден — обычные
//!   подсказки). С признаком `preprocess_v2` умолчание — профиль V2 с ролями выдержек, оценкой
//!   достаточности и одним уточняющим кругом; `variant: "m8.4" | "v2"` — только с `deep` и
//!   `trace`. Поле ответа `preprocess {outcome, steps, sources, selected, model_ms,
//!   model_tokens, seed_ms, label, round, attention, more, trace?}` (`outcome`: `ok | fallback | timeout | model_error | empty |
//!   off | skipped`; `trace` — при `trace: true`, только вместе с `deep`, иначе 400), срок —
//!   `preprocess.budget_ms` (не `recall.max_timeout_ms`) от приёма запроса, а с полем `timeout_ms`
//!   — меньший из него и срока препроцессинга (M8.9, волна правок стыков, W1: хук шлёт остаток
//!   своего ожидания, и повтор после сбоя сети не переждёт хук; обычные подсказки при этом
//!   собираются в срок хука `recall.timeout_ms`, не дольше `timeout_ms`), промпт — до 16 КиБ,
//!   справка — и в
//!   пределе `output_limit` (канал агента минус отложенный вывод хука, как у подсказок); не
//!   действует — обычный `prompt` и `warnings: ["preprocess off: <причина>"]`; справки нет, а
//!   модель не ответила — обычные подсказки и раз за сессию строка «препроцессинг недоступен».
//!   Ответ `session_start` — `hooks.preprocess: {on, budget_ms}`.
//! - **передача дел** (M8.5 §3 п. 1, признак `fresh_context`; подмодуль `handoff`) — раздел
//!   `### Прошлая работа (за N ч)` сразу за задачами у `session_start` с `source` `startup |
//!   clear | compact` или без `source` и у `recovery` (не после `resume` и `fork`): недавние
//!   сессии решения этого пользователя — запросы человека, команды с ошибкой и изменённые файлы
//!   из снимка, записи `changelog`/`insight` и задачи с ревизиями сессии; бюджет
//!   `recall.handoff_tokens` (600) внутри дайджеста, окно `recall.handoff_hours` (24), стойкость к
//!   пределу канала — как у обязательных строк; без учёта показа.
//!
//! Маршрут — служебный, рядом с `/search` и `/read`: `/recall` пишет только `usage` и
//! `session_seen`, а не память, поэтому `memory_writes` не растёт (решение контроллера R12).
//!
//! Код идей — раздел дайджеста, подсказки к `prompt`, строка плана и пакет `idea_review` — в
//! подмодуле `ideas` (M6.6 §11.1); подсказки к запросу `prompt` — разделы ответа, правила тишины
//! и подсказка-задача — в подмодуле `prompt` (M6.6 §3).
//!
pub(crate) mod deep;
// показ по факту доставки: токен `defer_seen` и подтверждения `ack` (M8.10 §4.2)
pub mod defer_ack;
/// Резерв срока справки препроцессинга на сборку и учёт показа, мс ([`deep::RESERVE_MS`]): его
/// копию держит клиент `zam` (`hook::DEEP_RESERVE_MS`, тест равенства — в клиенте).
pub use deep::RESERVE_MS as DEEP_RESERVE_MS;
// передача дел: раздел «Прошлая работа» (M8.5 §3 п. 1)
mod handoff;
mod ideas;
mod prompt;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::Extension;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;
use zam_core::shell::PATH_WORDS_MAX;
use zam_core::snapshot::LOCAL_SESSIONS_MAX;
use zam_core::space::{PROJECT_RULES_DIR, project_rule_rel};
use zam_core::{AGENT_BLOCK_VERSION, Id, SolutionGuid, TargetKind, TargetRef};
use zam_search::recall::{
    CoverageQuery, CoverageRule, HINT_PREFIX, Section, diagnostic_lines, error_regex_matches,
    error_terms, hint_line, is_common, is_error_code, normalize_error, one_line, pack_sections,
    reserved_text, strip_exit_header, subject_error_terms,
};
use zam_search::truncate_marked;
use zam_store::{
    Certainty, Entry, EntryFilter, EntryKind, EntryStatus, FtsQuery, NodeKind, RECALL_PART,
    SeenItem, SeenKey, SeenTarget, SessionTouch, SpaceKind, StoreError, TargetFilter, TokenCount,
    TriggerKind, UsageEvent, UsageKind, UsageSource, active_triggers, bump_epoch, count_tokens,
    insight_term_docs, list_children, list_entries, mark_seen_with_tokens, node_content,
    record_usages, search_fts_channels, seen_revs, seen_revs_any_epoch, session_holdout,
    touch_session,
};

use super::json_body;
use super::scope::Role;
use super::search::targets::{ScopeReq, SearchTarget, dedup_keep_order, resolve_targets};
use super::search::{Health, SOLUTION_HEADER, SearchPath};
use super::sessions::{McpOrigin, RequestSession, explicit_only, seen_session};
use super::user_settings::{UserFlags, cached_user_flags};
use crate::app::AppState;
use crate::attrib::{AREA_HEADER, SESSION_HEADER};
use crate::auth::{Principal, target_user_id};
use crate::check::Accounting;
use crate::config::{IdeasMode, RecallSection};
use crate::error::ApiError;

// имена идей — по прежним путям `api::recall::…` (MCP, тесты)
pub use ideas::{
    IDEA_REVIEW_BUDGET, IDEA_REVIEW_EMPTY, IDEA_REVIEW_LIMIT, IDEA_REVIEW_LIMIT_MAX,
    IDEA_REVIEW_NO_ACCESS, IDEA_REVIEW_NO_SOLUTION, IDEA_REVIEW_OFF, IDEA_REVIEW_READ_ONLY,
    IDEA_REVIEW_SIMILAR_MAX, IDEA_REVIEW_STEPS, IDEA_REVIEW_UNREGISTERED, IDEA_STOP_STEMS,
    IDEAS_REVIEW_HINT, PLAN_LINE, PLAN_LINE_NO_NEXT, REVIEW_QUEUE_LINE, SECTION_IDEAS_REVIEW,
};
use ideas::{
    QueueLine, REASON_IDEA, REASON_IDEA_REVIEW, digest_ideas, ideas_enabled, ideas_section_head,
    plan_line, queue_mark, review_pack, review_shown_line, solution_ideas_mode,
};
#[cfg(feature = "test-hooks")]
pub use ideas::{
    TEST_IDEA_LIGHT_OFF, TEST_IDEA_SEARCH_TIMES, TEST_SECOND_PASS_QUERIES, TEST_SLOW_IDEA_MARK,
    TEST_SLOW_QUEUE_MARK,
};
pub use prompt::TASK_HINTS_MAX;
use prompt::prompt_sections;
// порог короткого запроса — один на сервер и модель калибровки xtask (`zam_search::recall`);
// здесь — по пути `api::recall::…`, как `PROMPT_MAX` и `TERM_HINTS_MAX`
pub use zam_search::recall::PROMPT_SHORT_WORDS;

/// Предупреждение: сбор подсказок не уложился в срок (у хука — `recall.timeout_ms`, у явного
/// вызова — `max(recall.max_timeout_ms, recall.timeout_ms)`).
pub const WARN_RECALL_TIMEOUT: &str = "recall timeout";
/// Предупреждение: внутренний поиск подсказок к запросу не удался (ответ — тишина).
pub const WARN_PROMPT_SEARCH_FAILED: &str = "recall search failed";
/// Резерв срока на учёт показа (`session_seen`, `usage`), мс: сбор идёт до
/// `timeout_ms − резерв` (не больше половины `timeout_ms`).
pub const ACCOUNTING_RESERVE_MS: u64 = 40;
/// Тестовая метка заметки Rules: её чтение задерживается на [`TEST_SLOW_RULE_MS`] (фича
/// `test-hooks`, проверка частичного ответа по тайм-ауту).
#[cfg(feature = "test-hooks")]
pub const TEST_SLOW_RULE_MARK: &str = "zam-test-slow-rule";
#[cfg(feature = "test-hooks")]
const TEST_SLOW_RULE_MS: u64 = 40;
/// Тестовое начало id сессии: новая эпоха `session_seen` в `/recall` «не записывается» (фича
/// `test-hooks`, проверка ответа без фильтра повторов при сбое `bump_epoch`).
#[cfg(feature = "test-hooks")]
pub const TEST_EPOCH_FAIL_PREFIX: &str = "zam-test-epoch-fail";
/// Заметок Rules в дайджесте.
pub const RULES_MAX: usize = 20;
/// Предел текста одной заметки Rules в дайджесте и пакете восстановления (L1 правила, M6 §8),
/// токенов.
pub const RULE_L1_TOKENS: usize = 200;
/// Корневых узлов решения («L1 решения») в дайджесте.
pub const SOLUTION_ROOT_MAX: usize = 10;
/// Предел L0 корня решения в строке дайджеста, токенов (M6 §8: индекс корней).
pub const SOLUTION_ROOT_L0_TOKENS: usize = 20;
/// Предел L0 правила в строке, сокращённой под предел канала, токенов (повторное ревью 8a):
/// первая фраза L0, длиннее — с «…».
pub const RULE_L0_TOKENS: usize = 40;
/// Правило переводится в L0, только если L1 длиннее L0 больше чем в 1,4 раза (×10): выигрыш
/// меньше — смысл теряется сильнее, чем экономится канал (повторное ревью 8a, п. 3).
const RULE_L0_GAIN_X10: usize = 14;
/// Подсказок к запросу пользователя.
pub const PROMPT_MAX: usize = 3;
/// Строк словаря в подсказке к запросу пользователя (M4.5, спецификация §2.2 п. 2).
pub const TERM_HINTS_MAX: usize = 2;
/// `reason` подсказки термина словаря.
const REASON_GLOSSARY: &str = "glossary";
/// `reason` задачи: раздел `### Задачи` дайджеста и пакетов, подсказка-задача к `prompt`
/// (M6.6 §3.4).
const REASON_TASK: &str = "task";
/// `reason` записи о файле пакета под задачу: ревизия неизвестна (индекс ссылок её не несёт),
/// поэтому показ в `session_seen` не отмечается — иначе он гасил бы подсказки `prompt`.
const REASON_FILE: &str = "file";
/// Подсказок к ошибке инструмента.
pub const POST_TOOL_MAX: usize = 3;
/// Байт ошибки, по которым сопоставляется `error_regex`.
pub const ERROR_SCAN_MAX: usize = 64 * 1024;
/// Кандидатов записей журнала одного вида с пространства (запас на уже показанные).
const ENTRY_FETCH: usize = 30;
/// Предел `budget_tokens` запроса (как у `/read`).
const BUDGET_MAX: usize = 200_000;
/// Кандидатов поиска `prompt` до фильтра видов, балла и показанного.
const PROMPT_SEARCH_TOP_K: usize = 20;
/// Бюджет карточек внутреннего поиска `prompt` (не текста подсказок), токенов.
const PROMPT_SEARCH_BUDGET: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Event {
    SessionStart,
    Prompt,
    PostTool,
    /// Пакет восстановления (M4.5 §9.2) для агентов без `SessionStart compact`.
    Recovery,
    /// Пакет под задачу (M4.5 §9.4): хук `subagent-start` и MCP.
    Brief,
    /// Пакет разбора идей (M6.5 §7): очередь идей `new` с похожими записями — MCP и
    /// `zam idea queue`.
    IdeaReview,
    /// Пакет внутренней работы (M7.3 §6.3 п. 3): захват работы агента сессией —
    /// [`super::works::package`]; MCP и `zam work next`.
    Work,
}

impl Event {
    /// Тип подсказки в настройках пользователя `hooks.<тип>` (R5); `None` — без гейта.
    /// `recovery` и `brief` — явные вызовы (MCP, агенты без хуков; §0, §10): настройки
    /// подсказок хуков их не гасят. Хук `subagent-start` гейтится на клиенте, а пакет после
    /// `compact | resume` — ключами `session_start` и `recovery` события `session_start`.
    fn hook_kind(self) -> Option<&'static str> {
        match self {
            Event::SessionStart => Some("session_start"),
            Event::Prompt => Some("prompt"),
            Event::PostTool => Some("post_tool"),
            Event::Recovery | Event::Brief | Event::IdeaReview | Event::Work => None,
        }
    }

    /// Источник показа в `usage`: у пакета восстановления — `session_start` (так с задачи 9),
    /// у пакета под задачу — `brief` (в `usage.source` нет CHECK, миграция не нужна), у пакета
    /// разбора идей — `agent`: его зовёт сам агент, не хук.
    fn source(self) -> UsageSource {
        match self {
            Event::SessionStart | Event::Recovery => UsageSource::SessionStart,
            Event::Prompt => UsageSource::Prompt,
            Event::PostTool => UsageSource::PostTool,
            Event::Brief => UsageSource::Brief,
            // пакет работы показов в `usage` не пишет (это не подсказка, §6.3 п. 3)
            Event::IdeaReview | Event::Work => UsageSource::Agent,
        }
    }
}

/// Предел поля `timeout_ms` и срок явного вызова, мс: `max(recall.max_timeout_ms,
/// recall.timeout_ms)` — не меньше срока сервера: при `recall.timeout_ms` больше `max_timeout_ms`
/// (сетки замера ставят 60000) клиент может попросить и сам срок сервера (ревью задачи 19 M6, M-3).
fn timeout_field_max(cfg: &RecallSection) -> u64 {
    cfg.max_timeout_ms.max(cfg.timeout_ms)
}

/// Срок сбора запроса, мс (M6.6 §5.1, замечание 20): поле `timeout_ms` (`field`) важнее; без него
/// у хука — `recall.timeout_ms` (бюджет хуков), у явного вызова — [`timeout_field_max`]. Хук —
/// запрос без происхождения MCP (`mcp`) с событием `session_start | prompt | post_tool` или с полем
/// `code_map` (его шлют хуки `session-start` и `subagent-start`). Явные — все вызовы MCP и
/// `recovery`, `brief`, `idea_review` из REST и `zam` без `code_map`: агент ждёт пакет сам, а
/// поиск `brief` на CPU в 200 мс не укладывался. Хуки `zam` с M8.7 шлют поле сами (остаток своего
/// срока), без поля приходят только старые клиенты.
fn collect_timeout(
    field: Option<u64>,
    event: Event,
    code_map: bool,
    mcp: bool,
    cfg: &RecallSection,
) -> u64 {
    field.unwrap_or_else(|| {
        let hook = !mcp
            && (code_map || matches!(event, Event::SessionStart | Event::Prompt | Event::PostTool));
        if hook {
            cfg.timeout_ms
        } else {
            timeout_field_max(cfg)
        }
    })
}

/// Первый `session_start` сессии (M7.3 §6.5 п. 7): источник хука — не `compact`, `resume` или
/// `clear` (у них сессия та же, а строки волны — раз за сессию).
fn first_start(req: &RecallReq) -> bool {
    req.source
        .as_deref()
        .is_none_or(|s| !EPOCH_SOURCES.contains(&s.trim()))
}

/// Событие учёта выданных токенов (`session_tokens`, M4.5 §9.5): пакет восстановления — и по
/// `event: recovery`, и по `session_start` после `compact | resume`.
fn token_event(event: Event, recovery: bool) -> &'static str {
    match event {
        _ if recovery => "recovery",
        Event::SessionStart | Event::Recovery => "session_start",
        Event::Prompt => "prompt",
        Event::PostTool => "post_tool",
        Event::Brief => "brief",
        Event::IdeaReview => "idea_review",
        Event::Work => super::works::TOKEN_EVENT,
    }
}

/// Предел `task` пакета под задачу, символов (§9.4): длиннее — обрезка.
pub const BRIEF_TASK_MAX_CHARS: usize = 2000;
/// Предупреждение: `task` длиннее [`BRIEF_TASK_MAX_CHARS`] и обрезан.
pub const WARN_TASK_TRUNCATED: &str = "task truncated";
/// Решений, ловушек, файлов и задач в пакете под задачу — каждого.
pub const BRIEF_ENTRIES_MAX: usize = 3;
/// Терминов в пакете под задачу.
pub const BRIEF_TERMS_MAX: usize = 5;
/// Строка порядка работы субагента — последней в пакете `brief` (M8.8 §5): что записать в память
/// и что вернуть родителю.
pub const BRIEF_HANDOFF_LINE: &str = "Перед завершением: находки и решения — memory_log \
     (insight/changelog со ссылками на файлы); родителю — итог кратко со ссылками i:/c:/путями.";
/// Кандидатов поиска пакета под задачу до отбора видов и балла.
const BRIEF_SEARCH_TOP_K: usize = 30;
/// Путей из `task`, проверяемых по индексу ссылок.
const BRIEF_PATHS_MAX: usize = 32;
/// Заголовки разделов (общие для дайджеста и пакетов).
const SECTION_RULES: &str = "### Правила";
/// Раздел правил проекта (M9.1, правила проекта §6.1): сразу за [`SECTION_RULES`].
const SECTION_PROJECT_RULES: &str = "### Правила проекта";
/// Строка под заголовком [`SECTION_PROJECT_RULES`] — часть заголовка, выводится вместе с ним
/// (как [`IDEA_REVIEW_STEPS`]; §6.1).
const PROJECT_RULES_NOTE: &str =
    "Уточняют общие правила; при противоречии действует правило проекта.";
/// Разделы правил (§6.3): резерв сверх бюджета дайджеста и пакета восстановления, общий
/// приоритет под пределом канала; строки после правил — за последним из них.
const RULE_SECTIONS: [&str; 2] = [SECTION_RULES, SECTION_PROJECT_RULES];
/// `reason` правила проекта: раздел [`SECTION_PROJECT_RULES`] и подсказка к запросу (§6.2, §7.1).
const REASON_PROJECT_RULES: &str = "project_rules";
const SECTION_TASKS: &str = "### Задачи";
const SECTION_TERMS: &str = "### Термины";
const SECTION_TRAPS: &str = "### Ловушки";
const SECTION_FILES: &str = "### Файлы";
/// Раздел пакета под задачу с символами карты кода (M5.6 §10).
const SECTION_CODE: &str = "### Код";
/// Символов карты в разделе `SECTION_CODE`.
pub const BRIEF_CODE_MAX: usize = 5;

/// `source` хука `SessionStart`, после которого строится пакет восстановления.
const RECOVERY_SOURCES: [&str; 2] = ["compact", "resume"];
/// `source` хука `SessionStart`, начинающие новую эпоху `session_seen` (M6 §7.2): контекст
/// агента сжат, восстановлен или очищен.
pub const EPOCH_SOURCES: [&str; 3] = ["compact", "resume", "clear"];
/// Давность решений (`decision`) в пакете восстановления, дней (§9.2).
pub const RECOVERY_DECISIONS_DAYS: i64 = 7;
/// Заголовок раздела решений пакета восстановления.
const SECTION_DECISIONS: &str = "### Решения";
/// `reason` подсказки-решения пакета восстановления.
const REASON_DECISION: &str = "decision";

/// Тело запроса. Неизвестные поля игнорируются: клиент хуков может быть новее сервера.
#[derive(Deserialize)]
pub struct RecallReq {
    event: Event,
    /// Источник `SessionStart` хука (`startup | resume | clear | compact | fork`): `compact` и
    /// `resume` — пакет восстановления (M4.5 §9.2), прочие — обычный дайджест.
    source: Option<String>,
    session_id: Option<String>,
    solution: Option<String>,
    area: Option<String>,
    prompt: Option<String>,
    error: Option<String>,
    tool: Option<String>,
    budget_tokens: Option<usize>,
    agent_block_version: Option<u32>,
    /// Учитывать показ (`session_seen`, `usage`); `false` — хук `session-start` с выключенным в
    /// клиенте дайджестом зовёт `/recall` только ради `hooks` (задача 10, fix round 2).
    record: Option<bool>,
    /// Задача пакета `brief` (§9.4); нет или пусто — мини-дайджест.
    task: Option<String>,
    /// Сессия родителя (`brief` субагента): её захваченные задачи — первыми в мини-дайджесте.
    parent_id: Option<String>,
    /// Карта кода в ответе по настройке клиента `[hooks] code_map` (M5.6 §10): поле шлют хуки
    /// (`session-start`, `subagent-start`); есть поле — действует и `hooks.code_map`
    /// пользователя, нет (явный вызов REST/MCP `recovery`/`brief`) — не гасится.
    code_map: Option<bool>,
    /// Предел канала вывода хука (ревью 8a, C1): весь `text` укладывается в него сервером,
    /// клиент режет только страховочно. Нет у хука (старый клиент) — [`HOOK_OUTPUT_LIMIT`].
    output_limit: Option<OutputLimit>,
    /// Срок сбора этого запроса, мс (M6 §16 п. 19, CR-7): 1..=`max(recall.max_timeout_ms,
    /// recall.timeout_ms)`, больше — урезается, 0 — 400; нет — у хука `recall.timeout_ms`, у явного
    /// вызова (MCP; `recovery`, `brief`, `idea_review` без `code_map`) — верхний предел
    /// ([`collect_timeout`], M6.6 §5.1). С `deep: true` — срок справки препроцессинга (не больше
    /// `preprocess.budget_ms` минус резерв, поле не урезается пределом `recall.max_timeout_ms`), а
    /// обычные подсказки — в срок хука, не дольше поля (M8.9, волна правок стыков, W1).
    timeout_ms: Option<u64>,
    /// Идей в пакете `idea_review` (M6.5 §7): 1..=[`IDEA_REVIEW_LIMIT_MAX`], иначе 400; нет —
    /// [`IDEA_REVIEW_LIMIT`]. У прочих событий не действует.
    limit: Option<u32>,
    /// `post_tool` (M7.1 §4.6 п. 3): имена каталогов из аргументов команды (их шлёт хук `zam`,
    /// `zam_core::shell::path_words`) — в покрытие слов ошибки не идут; берутся первые
    /// [`PATH_WORDS_MAX`] (тот же предел, что у клиента), без учёта регистра. У прочих событий не
    /// действует.
    path_words: Option<Vec<String>>,
    /// Вид работы пакета `work` (M7.3 §6.3 п. 3): `probes | rules`; нет — любой. У прочих
    /// событий не действует.
    kind: Option<String>,
    /// Rules — в бюджете и пределе вывода, а не резервом сверх них (M7.6 §9.3 п. 2, CR-22):
    /// только `session_start` и `recovery` (`true` у прочих — 400); нет или `false` — резерв.
    rules_in_budget: Option<bool>,
    /// Локальный препроцессинг запроса (M8.4, подмодуль `deep`): только `prompt` (`true` у прочих
    /// — 400).
    deep: Option<bool>,
    /// Трасса отбора препроцессинга `preprocess.trace` (M8.4, офлайн-проверка потерь по
    /// стадиям): только вместе с `deep` (иначе — 400).
    trace: Option<bool>,
    /// Вариант отбора для сопоставимого замера: `m8.4 | v2`; только с `trace` (иначе — 400).
    variant: Option<String>,
    /// Показ по факту доставки (M8.10 §4.2): только `post_tool` с сессией — `session_seen` и
    /// `usage` не пишутся при выдаче, ответ несёт `defer_seen`; у прочих событий и без сессии
    /// молча не действует (Ruling F17).
    defer: Option<bool>,
    /// Подтверждения показа — токены `defer_seen` прежних ответов (M8.10 §4.2), любое событие;
    /// больше [`defer_ack::ACK_MAX`] — последние (Ruling F17).
    ack: Option<Vec<String>>,
    /// Живость сессий по процессам агента машины клиента (M8.10 §7 п. 6): только
    /// `session_start`, отбор — [`local_evidence`].
    local_sessions: Option<LocalSessionsReq>,
}

/// Поле `local_sessions` запроса (M8.10 §7 п. 6): id сессий, чей процесс агента жив (`live`) и
/// завершился (`gone`), свежие первыми.
#[derive(Deserialize, Default)]
struct LocalSessionsReq {
    #[serde(default)]
    live: Vec<String>,
    #[serde(default)]
    gone: Vec<String>,
}

/// Сырых id `local_sessions`, которые сверяются с базой: лишнее (чужой или неисправный клиент) не
/// стоит запроса к базе.
const LOCAL_SCAN_MAX: usize = 64;

/// Единица предела вывода: символы (Claude Code) или байты UTF-8 (Codex).
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum LimitUnit {
    Chars,
    Bytes,
}

/// Предел вывода канала `{unit, max}`.
#[derive(Deserialize, Clone, Copy, Debug)]
struct OutputLimit {
    unit: LimitUnit,
    max: usize,
}

impl OutputLimit {
    /// Размер текста в единицах предела.
    fn size(&self, text: &str) -> usize {
        match self.unit {
            LimitUnit::Chars => text.chars().count(),
            LimitUnit::Bytes => text.len(),
        }
    }

    fn fits(&self, text: &str) -> bool {
        self.size(text) <= self.max
    }
}

/// Предел вывода хука без поля `output_limit` (клиент до ревью 8a): самый строгий из
/// клиентских — Codex, 7500 байт (`zam-cli` `hook::output::CODEX_MAX_BYTES`).
const HOOK_OUTPUT_LIMIT: OutputLimit = OutputLimit {
    unit: LimitUnit::Bytes,
    max: 7500,
};
/// Наибольший `output_limit.max`.
const OUTPUT_LIMIT_MAX: usize = 1_000_000;

/// Предел вывода ответа: из запроса; у хука без поля (есть `source` или `code_map` — их шлют
/// только хуки, MCP — нет) — [`HOOK_OUTPUT_LIMIT`]; MCP и прочие — без предела.
fn output_limit(req: &RecallReq, mcp: bool) -> Option<OutputLimit> {
    req.output_limit.or_else(|| {
        (!mcp && (req.source.is_some() || req.code_map.is_some())).then_some(HOOK_OUTPUT_LIMIT)
    })
}

/// Правило раздела-резерва при укладке в предел вывода (ревью 8a, C1).
#[derive(Clone)]
struct FitRule<'c> {
    /// Раздел правила — индекс в [`RulesFit::parts`] (M9.1, правила проекта §6.3).
    part: usize,
    /// Место в приоритете ([`rule_order`]; при двух разделах — общий, [`joint_ranks`]).
    rank: usize,
    cand: &'c Cand,
    /// Блок: текст правила (до [`RULE_L1_TOKENS`]) или строка L0.
    block: String,
    /// Блок сокращён — текст обрезан с «…» или заменён строкой L0 (строка [`RULES_SHORT_NOTE`]).
    cut: bool,
}

/// Раздел правил при укладке в предел вывода (M9.1, правила проекта §6.3): индекс в упаковке,
/// правил, что не показаны, и строка о них ([`rules_hidden_line`] или
/// [`project_rules_hidden_line`]).
#[derive(Clone)]
struct FitPart {
    ri: usize,
    hidden: usize,
    hidden_line: fn(usize) -> String,
}

/// Правила разделов правил при укладке в предел вывода (ревью 8a, C1; M9.1, правила проекта
/// §6.3: `### Правила` и `### Правила проекта`) — в порядке вывода; «правило с конца приоритета»
/// выбирается по обоим разделам сразу, снятое считает строка своего раздела.
#[derive(Clone)]
struct RulesFit<'c> {
    parts: Vec<FitPart>,
    items: Vec<FitRule<'c>>,
}

impl<'c> RulesFit<'c> {
    /// Разделы-резервы правил упаковки ([`rules_reserved_all`]); нет — `None`. `hidden` —
    /// непоказанные по разделам [`RULE_SECTIONS`].
    fn of(
        packed: &[Section],
        picked: &[Vec<&'c Cand>],
        short: &HashMap<TargetRef, RuleShort>,
        hidden: [usize; 2],
    ) -> Option<Self> {
        let ris = rules_reserved_all(packed);
        (!ris.is_empty()).then(|| Self::at(&ris, packed, picked, short, hidden))
    }

    /// Правила разделов `ris` упаковки (каждый — раздел правил, [`rule_section_of`]).
    fn at(
        ris: &[usize],
        packed: &[Section],
        picked: &[Vec<&'c Cand>],
        short: &HashMap<TargetRef, RuleShort>,
        hidden: [usize; 2],
    ) -> Self {
        let mut parts = Vec::with_capacity(ris.len());
        let mut items = Vec::new();
        for &ri in ris {
            let kind = rule_section_of(packed[ri].title.as_deref()).unwrap_or(0);
            let part = parts.len();
            parts.push(FitPart {
                ri,
                hidden: hidden[kind],
                hidden_line: if kind == 0 {
                    rules_hidden_line
                } else {
                    project_rules_hidden_line
                },
            });
            items.extend(
                picked[ri]
                    .iter()
                    .zip(packed[ri].blocks.iter())
                    .map(|(c, b)| {
                        let s = short.get(&c.tref);
                        FitRule {
                            part,
                            rank: s.map_or(usize::MAX, |s| s.rank),
                            cand: c,
                            block: b.clone(),
                            cut: s.is_some_and(|s| s.cut),
                        }
                    }),
            );
        }
        Self { parts, items }
    }

    /// Блоки и подсказки каждого раздела — в упаковку.
    fn apply(&self, packed: &mut [Section], picked: &mut [Vec<&'c Cand>]) {
        for (pi, part) in self.parts.iter().enumerate() {
            let items: Vec<&FitRule<'c>> = self.items.iter().filter(|r| r.part == pi).collect();
            let sec = &mut packed[part.ri];
            sec.blocks = items.iter().map(|r| r.block.clone()).collect();
            if items.iter().any(|r| r.cut) {
                sec.blocks.push(RULES_SHORT_NOTE.to_string());
            }
            if part.hidden > 0 {
                sec.blocks.push((part.hidden_line)(part.hidden));
            }
            picked[part.ri] = items.iter().map(|r| r.cand).collect();
        }
    }

    /// У правила с конца приоритета, ещё с L1, — строка L0, если L1 длиннее L0 больше чем в
    /// `gain_x10 / 10` раза ([`RULE_L0_GAIN_X10`] — шаг (1), 10 — шаг (1′)); нечего — `false`.
    fn degrade(&mut self, short: &HashMap<TargetRef, RuleShort>, gain_x10: usize) -> bool {
        let next = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                short.get(&r.cand.tref).is_some_and(|s| {
                    // сравнивается смысл: строки L1 под заголовком правила и фраза L0
                    let b = &r.block;
                    s.l0 != *b
                        && s.l0.len() < b.len()
                        && l1_text(b).chars().count() * 10
                            > l0_text(&s.l0).chars().count() * gain_x10
                })
            })
            .max_by_key(|(_, r)| r.rank)
            .map(|(k, _)| k);
        let Some(k) = next else {
            return false;
        };
        let item = &mut self.items[k];
        item.block = short[&item.cand.tref].l0.clone();
        item.cut = true;
        true
    }

    /// У правила с конца приоритета, ещё не голого, — строка пути `<путь> … n:<id>` (шаг (1″));
    /// нечего — `false`.
    fn strip(&mut self, short: &HashMap<TargetRef, RuleShort>) -> bool {
        let next = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                short
                    .get(&r.cand.tref)
                    .is_some_and(|s| s.bare != r.block && s.bare.len() < r.block.len())
            })
            .max_by_key(|(_, r)| r.rank)
            .map(|(k, _)| k);
        let Some(k) = next else {
            return false;
        };
        let item = &mut self.items[k];
        item.block = short[&item.cand.tref].bare.clone();
        item.cut = true;
        true
    }

    /// Правило с конца приоритета (по обоим разделам) — прочь (его учитывает строка о
    /// непоказанных своего раздела).
    fn drop_last(&mut self) -> bool {
        let Some(k) = (0..self.items.len()).max_by_key(|&k| self.items[k].rank) else {
            return false;
        };
        let item = self.items.remove(k);
        self.parts[item.part].hidden += 1;
        true
    }
}

/// Раздел правил по заголовку раздела упаковки: индекс в [`RULE_SECTIONS`] (у правил проекта
/// заголовок — со строкой [`PROJECT_RULES_NOTE`], [`project_rules_head`]); прочие — `None`.
fn rule_section_of(title: Option<&str>) -> Option<usize> {
    let t = title?;
    RULE_SECTIONS
        .iter()
        .position(|s| t == *s || t.strip_prefix(s).is_some_and(|r| r.starts_with('\n')))
}

/// Разделы-резервы правил упаковки (M9.1, правила проекта §6.3): резервы с заголовком из
/// [`RULE_SECTIONS`], по порядку. Резерв не один: строка карты кода и с M8.7 — раздел
/// действующего протокола ([`SECTION_PROTOCOL`], §5.2) тоже вне бюджета, поэтому «первый
/// резерв» правил не означает.
fn rules_reserved_all(packed: &[Section]) -> Vec<usize> {
    packed
        .iter()
        .enumerate()
        .filter(|(_, s)| s.reserved && rule_section_of(s.title.as_deref()).is_some())
        .map(|(k, _)| k)
        .collect()
}

/// Токены разделов-резервов правил вида `kind` ([`RULE_SECTIONS`]) — с заголовком, как их
/// выводит упаковка (поля `rules_tokens` и `project_rules_tokens`, M6 §17 п. 3, §6.4).
fn rules_reserved_tokens(packed: &[Section], kind: usize) -> usize {
    rules_reserved_all(packed)
        .into_iter()
        .filter(|&ri| rule_section_of(packed[ri].title.as_deref()) == Some(kind))
        .map(|ri| count_tokens(&reserved_text(std::slice::from_ref(&packed[ri]))))
        .sum()
}

/// Текст L1 блока правила — строки под строкой правила.
fn l1_text(block: &str) -> &str {
    block.split_once('\n').map_or("", |(_, rest)| rest.trim())
}

/// Фраза строки L0 правила (`<путь> — <фраза> n:<id>`).
fn l0_text(line: &str) -> &str {
    let tail = line.split_once(" — ").map_or("", |(_, t)| t);
    tail.rsplit_once(" n:").map_or(tail, |(t, _)| t).trim()
}

/// Упаковка с Rules в бюджете (`rules_in_budget`, M7.6 §9.3 п. 2, CR-22): раздел Rules — раздел
/// бюджета `cap` и предела вывода `limit` на своём месте в порядке разделов, так что задачи,
/// ответы и идеи (раньше в порядке, а при пределе — стойкость [`KEEP_MANDATORY`] против 0 у
/// Rules) остаются, а правила уходят первыми. Пока хоть один блок раздела Rules не вошёл: у
/// правила с конца приоритета ([`rule_order`]) L1 → строка L0 (сначала с заметным выигрышем
/// [`RULE_L0_GAIN_X10`], затем любым), затем правила снимаются с конца — строка
/// [`rules_hidden_line`] называет их число (вместе со снятыми раньше, `hidden`); строки о снятом
/// пределом у раздела Rules нет: раздел каждый раз собирается заново. С разделом правил проекта
/// (M9.1, правила проекта §6.3) — так же по обоим разделам: «весь раздел вошёл» — все блоки
/// обоих, правило с конца — по общему приоритету, снятое считает строка своего раздела.
fn pack_rules_in_budget(
    packed: &mut [Section],
    picked: &mut [Vec<&Cand>],
    short: &HashMap<TargetRef, RuleShort>,
    hidden: [usize; 2],
    cap: usize,
    limit: Option<OutputLimit>,
) -> (String, Vec<(usize, usize)>) {
    let fits = |t: &str| limit.is_none_or(|l| l.fits(t));
    let pack = |p: &[Section]| pack_sections(p, cap, &count_tokens, &fits);
    let ris: Vec<usize> = packed
        .iter()
        .enumerate()
        .filter(|(_, s)| rule_section_of(s.title.as_deref()).is_some())
        .map(|(k, _)| k)
        .collect();
    if ris.is_empty() {
        return pack(packed);
    }
    let mut f = RulesFit::at(&ris, packed, picked, short, hidden);
    loop {
        let r = pack(packed);
        let whole = ris
            .iter()
            .all(|&ri| (0..packed[ri].blocks.len()).all(|bi| r.1.contains(&(ri, bi))));
        if whole || !(f.degrade(short, RULE_L0_GAIN_X10) || f.degrade(short, 10) || f.drop_last()) {
            return r;
        }
        f.apply(packed, picked);
    }
}

/// Упаковка в бюджет и предел вывода `limit` (ревью 8a, C1; M6 §8): Rules — первыми по
/// приоритету и сверх `digest_tokens`, остальное — в `min(cap, остаток предела)`. Не влезает:
/// (1) у правил с конца приоритета ([`rule_order`]) L1 заменяется строкой L0 (первая фраза,
/// до [`RULE_L0_TOKENS`], обрезка — с «…»; правило с L1 ≤ L0 × 1,4 пропускается), пока правила
/// и разделы в бюджете не уложатся, и в разделе — строка [`RULES_SHORT_NOTE`]; (2) снимаются
/// блоки в бюджете по стойкости `Section::keep` (0 → 1 → 2), внутри раздела — с конца; (1″)
/// прежде чем снять блок со стойкостью ≥ 2 (обязательные строки), строки L0 правил с конца
/// приоритета сокращаются до пути `<путь> … n:<id>` ([`rule_bare_block`]);
/// (3) правила (уже L0) снимаются с конца, а строка [`rules_hidden_line`] называет их число —
/// ни одно правило не пропадает молча. Два раздела правил (M9.1, правила проекта §6.3) — шаги те
/// же, «с конца приоритета» — по обоим сразу ([`joint_ranks`]), снятое — строкой своего раздела
/// ([`project_rules_hidden_line`] у правил проекта).
fn pack_limited(
    packed: &mut [Section],
    picked: &mut [Vec<&Cand>],
    short: &HashMap<TargetRef, RuleShort>,
    hidden: [usize; 2],
    cap: usize,
    limit: Option<OutputLimit>,
) -> (String, Vec<(usize, usize)>) {
    let free = |p: &[Section]| pack_sections(p, cap, &count_tokens, &|_| true);
    let Some(limit) = limit else {
        return free(packed);
    };
    let fits = |t: &str| limit.fits(t);
    let mut fit = RulesFit::of(packed, picked, short, hidden);
    if let Some(f) = fit.as_mut() {
        // (1) L1 → L0 с заметным выигрышем, пока правила с разделами в бюджете не влезут
        while !fits(&free(packed).0) && f.degrade(short, RULE_L0_GAIN_X10) {
            f.apply(packed, picked);
        }
        // (1′) предел снял бы ловушки, указатели или обязательные строки (`keep` ≥ 1) — L1 → L0
        // у остальных правил (L0 — целая первая фраза), прежде чем их снимать
        while loses_kept(packed, cap, &fits) && f.degrade(short, 10) {
            f.apply(packed, picked);
        }
        // (1″) предел снял бы обязательные строки (уведомления, задачи, ответы, идеи,
        // первая ловушка) — у правил с конца приоритета строка L0 сокращается до пути
        // (`<путь> … n:<id>`; ТС-2 Codex sh-05, правки ревью 8b): правило остаётся на месте со
        // ссылкой, обязательная строка — тоже. Впустую не сокращается: если обязательную строку
        // не спасти и со всеми правилами до пути, шаг пропускается (повторное ревью 8b)
        // Отдельная попытка для первой строки состояния. Если даже со всеми ссылками
        // снимок не влезет, это не должно отменять спасение задач и ответов.
        for keep in [KEEP_MANDATORY, KEEP_SNAPSHOT] {
            if keep == KEEP_SNAPSHOT && !packed.iter().any(|s| s.keep_head == Some(keep)) {
                continue;
            }
            if !loses_at(packed, cap, &fits, keep)
                || !rescues_at(f, packed, picked, short, cap, &fits, keep)
            {
                continue;
            }
            while loses_at(packed, cap, &fits, keep) && f.strip(short) {
                f.apply(packed, picked);
            }
        }
        // (3) сами правила (L0) не влезают — с конца, со строкой о непоказанных
        while limit.size(&reserved_text(packed)) + 1 > limit.max && f.drop_last() {
            f.apply(packed, picked);
        }
    }
    // (2) разделы в бюджете — по стойкости, пока весь текст (со строками о снятом) не влезет;
    // не влезает и без них — правила с конца, со строкой о непоказанных
    loop {
        let r = pack_sections(packed, cap, &count_tokens, &fits);
        if fits(&r.0) {
            return r;
        }
        let Some(f) = fit.as_mut() else {
            return r;
        };
        if !f.drop_last() {
            return r;
        }
        f.apply(packed, picked);
    }
}

/// Снимет ли упаковка в пределе хоть один блок со стойкостью ≥ [`KEEP_POINTERS`] (ловушки,
/// указатели, обязательные строки), что вошёл бы в бюджет без предела, — условие шага (1′).
fn loses_kept(packed: &[Section], cap: usize, fits: &dyn Fn(&str) -> bool) -> bool {
    loses_at(packed, cap, fits, KEEP_POINTERS)
}

/// Пробная укладка со всеми правилами до пути не снимает блоков со стойкостью ≥ `keep`.
fn rescues_at<'c>(
    f: &RulesFit<'c>,
    packed: &[Section],
    picked: &[Vec<&'c Cand>],
    short: &HashMap<TargetRef, RuleShort>,
    cap: usize,
    fits: &dyn Fn(&str) -> bool,
    keep: u8,
) -> bool {
    let mut trial = f.clone();
    while trial.strip(short) {}
    let (mut tp, mut tk) = (packed.to_vec(), picked.to_vec());
    trial.apply(&mut tp, &mut tk);
    !loses_at(&tp, cap, fits, keep)
}

/// Снимет ли упаковка в пределе хоть один блок со стойкостью ≥ `keep`, что вошёл бы в бюджет без
/// предела.
fn loses_at(packed: &[Section], cap: usize, fits: &dyn Fn(&str) -> bool, keep: u8) -> bool {
    let (_, all) = pack_sections(packed, cap, &count_tokens, &|_| true);
    let (_, got) = pack_sections(packed, cap, &count_tokens, fits);
    all.iter().any(|&(si, bi)| {
        !packed[si].reserved && packed[si].keep_of(bi) >= keep && !got.contains(&(si, bi))
    })
}

/// Кандидат в подсказки.
struct Cand {
    /// Индекс цели (базы) в области запроса.
    target: usize,
    tref: TargetRef,
    rev: i64,
    /// Ссылка `i:|n:|c:<id>`.
    reference: String,
    kind: &'static str,
    title: String,
    certainty: Option<String>,
    reason: &'static str,
    /// Markdown подсказки (строка и, возможно, строки с отступом).
    block: String,
    /// Возраст записи в днях (M4.5 §7); `None` — не запись памяти или время неизвестно.
    age_days: Option<u32>,
}

/// Возраст подсказки (M4.5 §7): от `updated_at`, у заметки с `verified_at` — от более позднего.
fn age_of(updated_at: jiff::Timestamp, verified_at: Option<&str>) -> Option<u32> {
    Some(zam_store::time::age_days(
        zam_store::time::now(),
        updated_at,
        verified_at,
    ))
}

/// Возраст элемента внутреннего поиска (`age_days` его JSON).
fn item_age(it: &Value) -> Option<u32> {
    it["age_days"]
        .as_u64()
        .map(|d| u32::try_from(d).unwrap_or(u32::MAX))
}

/// Срок сбора подсказок ([`collect_timeout`]).
struct Deadline {
    at: Instant,
    expired: bool,
}

impl Deadline {
    /// Шаг сбора до срока: `None` — срок вышел (до шага или во время него).
    async fn step<T>(&mut self, f: impl std::future::Future<Output = T>) -> Option<T> {
        if self.expired || Instant::now() >= self.at {
            self.expired = true;
            return None;
        }
        match tokio::time::timeout_at(self.at, f).await {
            Ok(v) => Some(v),
            Err(_) => {
                self.expired = true;
                None
            }
        }
    }
}

fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 100_000.0).round() / 100.0
}

fn certainty_str(c: Option<Certainty>) -> Option<String> {
    c.map(|c| c.as_str().to_string())
}

/// `data.kind` записи (вид инсайта или изменения), если задан строкой.
fn data_kind(e: &Entry) -> String {
    e.data
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn entry_ref(e: &Entry) -> String {
    format!("{}:{}", e.kind.ref_letter(), e.id)
}

/// Заголовок записи в подсказке агенту — без секретов (задача 5 M7.1, спецификация M7 §4.3.1
/// п. 5): `/recall` — текст для агента (WebUI его не зовёт), поэтому маска — для любого
/// принципала, как [`masked_clip`] с M4 **[решение исполнителя, задача 5]**.
fn hint_title(title: &str) -> String {
    crate::api::agent_view::mask(title).into_owned()
}

/// Подсказка-запись журнала.
fn entry_cand(target: usize, e: &Entry, reason: &'static str, lead: &str) -> Cand {
    let kind = data_kind(e);
    let certainty = certainty_str(e.certainty);
    let reference = entry_ref(e);
    let title = hint_title(&e.title);
    let block = hint_line(
        lead,
        &title,
        &[kind.as_str(), certainty.as_deref().unwrap_or_default()],
        &reference,
    );
    Cand {
        target,
        tref: TargetRef {
            kind: TargetKind::Entry,
            id: e.id,
        },
        rev: e.rev,
        reference,
        kind: e.kind.as_str(),
        title,
        certainty,
        reason,
        block,
        age_days: age_of(e.updated_at, None),
    }
}

/// Подсказка-индекс записи журнала (M6 §8: changelog и revisit): `<ссылка> «<заголовок>» · Nt`,
/// `N` — размер записи (заголовок и тело) счётчиком выдачи: агент решает, читать ли её
/// (оценка по исходнику: маска меняет его на единицы токенов, а скан тела на горячем пути
/// подсказок не нужен).
fn index_cand(target: usize, e: &Entry, reason: &'static str) -> Cand {
    let mut c = entry_cand(target, e, reason, "");
    let size = count_tokens(&format!("{}\n\n{}", e.title, e.body));
    // заголовок — до `SOLUTION_ROOT_L0_TOKENS`, как L0 корня (ревью 8a, M3); без секретов
    let title = one_line(&c.title);
    let cap = zam_store::budget_cap(SOLUTION_ROOT_L0_TOKENS);
    let (title, _) = truncate_marked(&title, cap, &count_tokens);
    c.block = format!("{} «{title}» · {size}t", c.reference);
    c
}

/// Пространства цели для записей журналов (insight, changelog): решение и Knowledge.
fn entry_spaces(t: &SearchTarget) -> Vec<Id> {
    t.spaces
        .iter()
        .filter(|s| matches!(s.kind, SpaceKind::Knowledge | SpaceKind::Solution))
        .map(|s| s.id)
        .collect()
}

fn team_cand(targets: &[SearchTarget], c: &Cand) -> bool {
    matches!(targets[c.target].role, Role::Team(_))
}

fn level_priority(targets: &[SearchTarget], c: &Cand) -> u8 {
    if team_cand(targets, c) {
        2
    } else if targets[c.target]
        .spaces
        .iter()
        .any(|s| s.kind == SpaceKind::Solution)
    {
        1
    } else {
        3
    }
}

async fn shadow_team(
    targets: &[SearchTarget],
    sections: &mut [(Option<&'static str>, Vec<Cand>)],
) -> Result<(), ApiError> {
    let mut origins = HashMap::new();
    for (index, target) in targets.iter().enumerate() {
        if !matches!(target.role, Role::Team(_)) {
            continue;
        }
        let keys = sections
            .iter()
            .flat_map(|(_, cands)| cands)
            .filter(|c| c.target == index)
            .map(|c| {
                (
                    match c.tref.kind {
                        TargetKind::Node => "node",
                        _ => "entry",
                    }
                    .to_string(),
                    c.tref.id,
                )
            })
            .collect();
        for (key, origin) in super::team::source_origins(&target.db, keys).await? {
            origins.insert((index, key.1), origin);
        }
    }
    if origins.is_empty() {
        return Ok(());
    }
    let origin = |c: &Cand| {
        let kind = match c.tref.kind {
            TargetKind::Node => "node",
            _ => "entry",
        }
        .to_string();
        if team_cand(targets, c) {
            origins
                .get(&(c.target, c.tref.id))
                .cloned()
                .map(|(owner, _, id)| (owner, kind.clone(), id))
                .unwrap_or((targets[c.target].owner, kind, c.tref.id))
        } else {
            (targets[c.target].owner, kind, c.tref.id)
        }
    };
    let mut best: HashMap<(Id, String, Id), u8> = HashMap::new();
    for c in sections.iter().flat_map(|(_, cands)| cands) {
        let priority = level_priority(targets, c);
        best.entry(origin(c))
            .and_modify(|old| *old = (*old).min(priority))
            .or_insert(priority);
    }
    for (_, cands) in sections.iter_mut() {
        cands.retain(|c| best.get(&origin(c)) == Some(&level_priority(targets, c)));
    }
    shadow_team_blocks(sections, &|c| level_priority(targets, c), &|c| {
        team_cand(targets, c)
    });
    Ok(())
}

fn shadow_team_blocks(
    sections: &mut [(Option<&'static str>, Vec<Cand>)],
    level: &dyn Fn(&Cand) -> u8,
    team: &dyn Fn(&Cand) -> bool,
) {
    let block_key = |c: &Cand| format!("{}:{}", c.kind, c.block.replace(&c.reference, ""));
    let team_blocks: HashSet<String> = sections
        .iter()
        .flat_map(|(_, cands)| cands)
        .filter(|c| team(c))
        .map(block_key)
        .collect();
    let mut best_blocks: HashMap<String, u8> = HashMap::new();
    for c in sections.iter().flat_map(|(_, cands)| cands) {
        let key = block_key(c);
        if team_blocks.contains(&key) {
            let priority = level(c);
            best_blocks
                .entry(key)
                .and_modify(|old| *old = (*old).min(priority))
                .or_insert(priority);
        }
    }
    for (_, cands) in sections {
        cands.retain(|c| {
            best_blocks
                .get(&block_key(c))
                .is_none_or(|best| *best == level(c))
        });
    }
}

fn prepare_team(targets: &[SearchTarget], sections: &mut [(Option<&'static str>, Vec<Cand>)]) {
    for (_, cands) in sections {
        for c in cands.iter_mut() {
            if team_cand(targets, c) {
                c.block = c
                    .block
                    .replacen(HINT_PREFIX, &format!("{HINT_PREFIX}[команда] "), 1);
            }
        }
        cands.sort_by_key(|c| level_priority(targets, c));
    }
}

fn team_cap(total: usize, share: f64) -> usize {
    if share <= 0.0 {
        0
    } else {
        ((total as f64 * share).round() as usize).max(1).min(total)
    }
}

/// Пространство решения в области: `(цель, пространство)`.
fn solution_space(targets: &[SearchTarget]) -> Option<(usize, Id)> {
    targets.iter().enumerate().find_map(|(i, t)| {
        t.spaces
            .iter()
            .find(|s| s.kind == SpaceKind::Solution)
            .map(|s| (i, s.id))
    })
}

/// GUID решения запроса (`solution` тела или `X-Zam-Solution`) — только если решение в
/// области [`resolve_targets`]: своё (пространство решения личной цели) или чужое с действующим
/// доступом (отдельная цель). Ожидание, отказ, отзыв доступа и неизвестный GUID — `None`:
/// разделы по GUID (окружение Vault, файлы `brief`) исключают решение так же, как поиск.
fn scoped_solution(
    targets: &[SearchTarget],
    req: &RecallReq,
    headers: &HeaderMap,
) -> Option<SolutionGuid> {
    let guid = super::files::query_solution(req.solution.as_deref(), headers)
        .ok()
        .flatten()?;
    targets
        .iter()
        .any(|t| match &t.solution {
            Some(info) => info.guid == guid,
            None => t.spaces.iter().any(|s| {
                s.kind == SpaceKind::Solution && s.solution_guid.as_deref() == Some(guid.as_str())
            }),
        })
        .then_some(guid)
}

/// Пространство вида `kind` личной базы (цель без чужого решения).
fn team_space(targets: &[SearchTarget]) -> Option<(usize, Id)> {
    targets.iter().enumerate().find_map(|(i, target)| {
        matches!(target.role, Role::Team(_))
            .then(|| target.spaces.first().map(|space| (i, space.id)))
            .flatten()
    })
}

fn personal_space(targets: &[SearchTarget], kind: SpaceKind) -> Option<(usize, Id)> {
    targets.iter().enumerate().find_map(|(i, t)| {
        if t.solution.is_some() {
            return None;
        }
        t.spaces.iter().find(|s| s.kind == kind).map(|s| (i, s.id))
    })
}

/// Обход баз области (ревью задачи 3, M6): живые цели (`health.alive`) с непустым списком
/// пространств `spaces_of(i, цель)` — `(i, база, пространства)` по порядку целей. Живость
/// берётся на момент вызова: шаг обхода (`health.soft`) исключает только свою цель, так что
/// это то же, что проверка на каждом шаге.
fn live_targets(
    health: &Health<'_>,
    spaces_of: impl Fn(usize, &SearchTarget) -> Vec<Id>,
) -> Vec<(usize, zam_store::Db, Vec<Id>)> {
    health
        .targets()
        .iter()
        .enumerate()
        .filter(|(i, _)| health.alive[*i])
        .filter_map(|(i, t)| {
            let ids = spaces_of(i, t);
            (!ids.is_empty()).then(|| (i, t.db.clone(), ids))
        })
        .collect()
}

/// Пространства цели `i` из списка `(цель, пространство)`.
fn spaces_of(spaces: &[(usize, Id)], i: usize) -> Vec<Id> {
    spaces
        .iter()
        .filter(|(t, _)| *t == i)
        .map(|(_, s)| *s)
        .collect()
}

/// Записи журнала пространств `spaces` по фильтру `f` (без пространства) — новые первыми.
async fn entries_of(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
    f: impl Fn(Id) -> EntryFilter,
) -> Result<Vec<(usize, Entry)>, ApiError> {
    let mut out: Vec<(usize, Entry)> = Vec::new();
    for &(i, space) in spaces {
        if !health.alive[i] {
            continue;
        }
        let db = health.targets()[i].db.clone();
        let Some(r) = deadline.step(list_entries(&db, f(space))).await else {
            break;
        };
        if let Some((rows, _)) = health.soft(i, r)? {
            out.extend(rows.into_iter().map(|e| (i, e)));
        }
    }
    out.sort_by_key(|e| std::cmp::Reverse((e.1.created_at, e.1.id)));
    Ok(out)
}

/// Фильтр ленты записей вида `kind` пространства `space` (без статусов и `data.kind`).
fn entry_filter(space: Id, kind: EntryKind) -> EntryFilter {
    EntryFilter {
        space_id: space,
        kind: Some(kind),
        limit: ENTRY_FETCH,
        ..Default::default()
    }
}

/// Предел `next_step` и `blocker` в строке задачи дайджеста, символов.
const TASK_LINE_TEXT_CHARS: usize = 200;
/// Давность ответа на вопрос для `### Ответы человека`, дней (M4.5 §4).
pub const ANSWERS_DAYS: i64 = 14;
/// Заголовков открытых вопросов в дайджесте.
pub const OPEN_QUESTIONS_TITLES: usize = 3;
/// Заголовков в строке открытых задач `Открыто задач: N — «…», …` раздела `### Задачи`
/// (M6.6 §4.2, решение координатора 7).
pub const OPEN_TASKS_TITLES: usize = 3;
/// Предел заголовка задачи в строках агенту, символов: строка открытых задач, строка задачи
/// дайджеста ([`task_block`]) и подсказка-задача к запросу (`prompt::task_prompt_cands`);
/// заголовок везде проходит [`masked_clip`] (финальное ревью M6.6, Minor 3).
const TASK_TITLE_CHARS: usize = 80;
/// `reason` подсказки с ответом на вопрос: показывается сессии один раз.
const REASON_ANSWER: &str = "answer";
/// Заголовок раздела дайджеста с ответами.
const SECTION_ANSWERS: &str = "### Ответы человека";
/// Заголовок раздела окружения дайджеста (Vault `host`/`environment`, M4.5 §8).
const SECTION_ENVIRONMENT: &str = "### Окружение";
/// Записей окружения в дайджесте.
pub const ENVIRONMENT_MAX: usize = 5;
/// `reason` строки окружения: не запись журнала — ни `session_seen`, ни `usage`.
const REASON_ENVIRONMENT: &str = "environment";
/// Заголовок раздела дайджеста с открытыми вопросами.
const SECTION_OPEN_QUESTIONS: &str = "### Открытые вопросы";

/// Обрезка текста до `max` символов с многоточием.
fn clip(s: &str, max: usize) -> String {
    let s = one_line(s);
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Текст агенту без секретов и до `max` символов: маска — до обрезки (ревью задачи 3, M4),
/// иначе ключ, разрезанный границей, маска не узнала бы и его начало ушло бы в выдачу.
fn masked_clip(s: &str, max: usize) -> String {
    clip(&zam_markdown::mask_text(s), max)
}

/// Строка задачи дайджеста: `ZeroAIMemory: [<статус>] <заголовок> — далее: <next_step> —
/// k:<id>`, у `blocked` после ссылки — ` — блокер: <blocked_by>`. `next_step` и `blocked_by` —
/// свободный текст до 1000 символов (туда попадают команды с ключами): секреты маскируются, как
/// в L1 правил и ответах (финальное ревью M4.5, M-2); заголовок — тоже, и до
/// [`TASK_TITLE_CHARS`] символов, как в строке открытых задач (финальное ревью M6.6, Minor 3).
/// `claim` — пометка захвата у `open`: `[open · <пометка>]`. `step` — задача этой сессии в пакете
/// восстановления (M8.7 §3.3): перед ссылкой — `(шаг от <YYYY-MM-DD HH:MM> UTC)` по `updated_at`.
fn task_block(e: &Entry, claim: Option<&str>, step: bool) -> String {
    let t = zam_store::TaskData::from_stored(&e.data);
    let status = e.status.map_or("open", EntryStatus::as_str);
    let status = match claim {
        Some(m) => format!("{status} · {m}"),
        None => status.to_string(),
    };
    let title = masked_clip(&e.title, TASK_TITLE_CHARS);
    let mut s = format!("ZeroAIMemory: [{status}] {title}");
    if let Some(n) = &t.next_step {
        let n = masked_clip(n, TASK_LINE_TEXT_CHARS);
        s.push_str(&format!(" — далее: {n}"));
    }
    if step {
        s.push_str(&format!(" (шаг от {} UTC)", utc_minutes(e.updated_at)));
    }
    s.push_str(&format!(" — {}", entry_ref(e)));
    if e.status == Some(EntryStatus::Blocked)
        && let Some(b) = &t.blocked_by
    {
        let b = masked_clip(b, TASK_LINE_TEXT_CHARS);
        s.push_str(&format!(" — блокер: {b}"));
    }
    s
}

/// Пометка захваченной задачи `open` в строке дайджеста (предложение zero-agent, задача 8a).
const CLAIMED_MINE: &str = "захвачена этой сессией";
/// Пометка задачи `open`, захваченной другой сессией.
const CLAIMED_OTHER: &str = "захвачена другой сессией";
/// Пометка захваченной задачи `open` в ответе без сессии (чья — неизвестно).
const CLAIMED_ANY: &str = "захвачена";
/// Пометка задачи `open`, захваченной родителем, в пакете субагенту (`brief`, ревью 8a, M1).
const CLAIMED_PARENT: &str = "захвачена родительской сессией";

/// Задачи `in_progress` и `blocked` пространств `spaces` и задачи `open` с живым захватом
/// (`claim` статус не меняет — без них захваченная задача не видна): захваченные сессией
/// запроса — первыми, затем `in_progress`/`blocked`, затем `open`, захваченные другими; внутри —
/// недавно менявшиеся первыми. У `open` в строке — пометка захвата ([`CLAIMED_MINE`],
/// [`CLAIMED_OTHER`]); у задач `step` (задачи сессии в пакете восстановления, M8.7 §3.3) — время
/// шага ([`task_block`]).
async fn task_cands(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
    session: Option<&str>,
    mine_mark: &'static str,
    step: &HashSet<Id>,
) -> Result<Vec<Cand>, ApiError> {
    let now = zam_store::time::now();
    let claimed = |e: &Entry| {
        zam_store::TaskData::from_stored(&e.data)
            .claimed_by
            .filter(|c| c.live(now))
    };
    let mut rows = entries_of(health, deadline, spaces, |s| EntryFilter {
        statuses: vec![EntryStatus::InProgress, EntryStatus::Blocked],
        ..entry_filter(s, EntryKind::Task)
    })
    .await?;
    // `open` — отдельной выборкой (последние `ENTRY_FETCH` по пространству): незахваченные
    // задачи `open` не вытесняют из выборки задачи в работе
    let open = entries_of(health, deadline, spaces, |s| EntryFilter {
        statuses: vec![EntryStatus::Open],
        ..entry_filter(s, EntryKind::Task)
    })
    .await?;
    rows.extend(open.into_iter().filter(|(_, e)| claimed(e).is_some()));
    let mine = |e: &Entry| session.is_some_and(|sid| claimed(e).is_some_and(|c| c.session == sid));
    let rank = |e: &Entry| match (mine(e), e.status) {
        (true, _) => 0,
        (false, Some(EntryStatus::Open)) => 2,
        _ => 1,
    };
    rows.sort_by_key(|(_, e)| (rank(e), std::cmp::Reverse((e.updated_at, e.id))));
    Ok(rows
        .iter()
        .map(|(i, e)| {
            let mut c = entry_cand(*i, e, REASON_TASK, "");
            let mark = (e.status == Some(EntryStatus::Open)).then(|| match session {
                _ if mine(e) => mine_mark,
                Some(_) => CLAIMED_OTHER,
                None => CLAIMED_ANY,
            });
            c.block = task_block(e, mark, step.contains(&e.id));
            c
        })
        .collect())
}

/// Время в строках о шаге задачи (M8.7 §3.3): `YYYY-MM-DD HH:MM` UTC — абсолютное, дайджест
/// остаётся детерминирован по состоянию базы.
fn utc_minutes(t: jiff::Timestamp) -> String {
    t.to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

/// Строк-действий о застое задачи сессии в разделе `### Задачи` (M8.7 §3.3).
pub const STALE_TASK_LINES_MAX: usize = 2;

/// Строка-действие о застое задачи сессии (M8.7 §3.3): заголовок — без секретов и до
/// `TASK_TITLE_CHARS` символов, время шага — `utc_minutes`.
pub fn stale_task_line(id: Id, title: &str, step_at: jiff::Timestamp) -> String {
    format!(
        "ZeroAIMemory: ⚠ задача k:{id} «{}» — шаг не обновлялся с {} UTC, а сессия работала \
         после — обнови status и next_step (memory_update_entry action=status; без MCP — zam \
         task status).",
        masked_clip(title, TASK_TITLE_CHARS),
        utc_minutes(step_at)
    )
}

/// Задачи сессии запроса в дайджесте и пакете восстановления (M8.7 §3.3).
#[derive(Default)]
struct OwnTasks {
    /// Строки-действия о застое — первыми в разделе `### Задачи`.
    stale_lines: Vec<String>,
    /// Задачи этих строк: раздел снимка их строку `задача k:… не обновлялась` не повторяет.
    stale_ids: HashSet<Id>,
    /// Задачи сессии (`session_tasks`): в пакете восстановления их строки — с временем шага.
    ids: HashSet<Id>,
}

/// Задачи сессии `session` ([`zam_store::session_tasks`], пространства `spaces` — решение и
/// Knowledge запроса) и строки-действия о застое (M8.7 §3.3): задача `in_progress`, чей
/// `updated_at` раньше последнего обращения сессии до этого запроса (`last_seen` — строка сессии,
/// прочитанная до касания) больше чем на `recall.task_stale_min`; до [`STALE_TASK_LINES_MAX`]
/// строк в порядке задач сессии (недавно менявшиеся первыми). Без сессии или её строки — пусто.
async fn own_tasks(
    st: &AppState,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
    session: Option<&str>,
    last_seen: Option<jiff::Timestamp>,
) -> Result<OwnTasks, ApiError> {
    let mut out = OwnTasks::default();
    let Some(sid) = session else {
        return Ok(out);
    };
    let now = zam_store::time::now();
    let mut tasks: Vec<zam_store::SessionTask> = Vec::new();
    for (i, db, ids) in live_targets(health, |i, _| spaces_of(spaces, i)) {
        let Some(r) = deadline
            .step(zam_store::session_tasks(
                &db,
                &ids,
                sid,
                now,
                zam_store::SESSION_TASKS_MAX,
            ))
            .await
        else {
            break;
        };
        if let Some(rows) = health.soft(i, r)? {
            tasks.extend(rows);
        }
    }
    tasks.sort_by_key(|t| std::cmp::Reverse((t.updated_at, t.id)));
    tasks.truncate(zam_store::SESSION_TASKS_MAX);
    out.ids = tasks.iter().map(|t| t.id).collect();
    let Some(seen) = last_seen else {
        return Ok(out);
    };
    let stale = jiff::SignedDuration::from_mins(i64::from(st.cfg.recall.task_stale_min));
    for t in tasks
        .iter()
        .filter(|t| t.status == EntryStatus::InProgress && t.updated_at + stale < seen)
        .take(STALE_TASK_LINES_MAX)
    {
        out.stale_lines
            .push(stale_task_line(t.id, &t.title, t.updated_at));
        out.stale_ids.insert(t.id);
    }
    Ok(out)
}

/// Строка ответа на вопрос: `ZeroAIMemory: ответ на «<вопрос>»: <ответ> — q:<id> → i:<решение>`.
fn answer_block(e: &Entry, qd: &zam_store::QuestionData, a: &zam_store::Answer) -> String {
    let q = masked_clip(&e.title, TASK_LINE_TEXT_CHARS);
    let ans = masked_clip(&a.brief(&qd.options), TASK_LINE_TEXT_CHARS);
    format!(
        "ZeroAIMemory: ответ на «{q}»: {ans} — {} → i:{}",
        entry_ref(e),
        a.decision_id
    )
}

/// Ответы человека за [`ANSWERS_DAYS`] дней (до сеанса показа — по `session_seen`) и строка
/// открытых вопросов `N открытых: «…», «…», «…»` (до [`OPEN_QUESTIONS_TITLES`]).
async fn question_cands(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
) -> Result<(Vec<Cand>, Option<String>), ApiError> {
    let since = zam_store::days_ago(
        zam_store::time::day_start_utc(zam_store::time::now()),
        ANSWERS_DAYS,
    );
    let mut answered: Vec<(usize, Entry, zam_store::Answer)> = Vec::new();
    // заголовки открытых вопросов всех баз с временем создания: берутся новейшие по общей
    // сортировке
    let (mut open_n, mut titles) = (0usize, Vec::<(jiff::Timestamp, String)>::new());
    for (i, db, ids) in live_targets(health, |i, _| spaces_of(spaces, i)) {
        let Some(r) = deadline
            .step(zam_store::recent_answered(&db, &ids, since, ENTRY_FETCH))
            .await
        else {
            break;
        };
        if let Some(rows) = health.soft(i, r)? {
            for e in rows {
                if let Some(a) = zam_store::QuestionData::from_stored(&e.data).answer {
                    answered.push((i, e, a));
                }
            }
        }
        let Some(r) = deadline
            .step(zam_store::open_questions(&db, &ids, OPEN_QUESTIONS_TITLES))
            .await
        else {
            break;
        };
        if let Some((n, t)) = health.soft(i, r)? {
            open_n += n;
            titles.extend(t);
        }
    }
    answered.sort_by_key(|(_, e, a)| std::cmp::Reverse((a.answered_at, e.id)));
    let cands = answered
        .iter()
        .map(|(i, e, a)| {
            let qd = zam_store::QuestionData::from_stored(&e.data);
            let mut c = entry_cand(*i, e, REASON_ANSWER, "");
            c.block = answer_block(e, &qd, a);
            c
        })
        .collect();
    titles.sort_by(|a, b| b.cmp(a));
    let line = (open_n > 0).then(|| {
        let list: Vec<String> = titles
            .iter()
            .take(OPEN_QUESTIONS_TITLES)
            .map(|(_, t)| format!("«{}»", masked_clip(t, TASK_LINE_TEXT_CHARS)))
            .collect();
        format!("{open_n} открытых: {}", list.join(", "))
    });
    Ok((cands, line))
}

/// Строка открытых задач раздела `### Задачи` (M6.6 §4.2, замечание 28а): `N` — живые задачи
/// `open` пространств `spaces` (решение и Knowledge), заголовки — до [`OPEN_TASKS_TITLES`] задач
/// без живого захвата (захваченные уже строками раздела, [`task_cands`]) по
/// [`zam_store::OpenTask::order_key`]: `priority`, затем новые. От сессии не зависит —
/// детерминизм дайджеста сохраняется. Открытых нет — `None`.
async fn open_tasks_line(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
) -> Result<Option<String>, ApiError> {
    // число и заголовки всех баз: заголовки сливаются по общему ключу порядка
    let (mut n, mut tasks) = (0usize, Vec::<zam_store::OpenTask>::new());
    for (i, db, ids) in live_targets(health, |i, _| spaces_of(spaces, i)) {
        let Some(r) = deadline
            .step(zam_store::open_tasks(&db, &ids, OPEN_TASKS_TITLES))
            .await
        else {
            break;
        };
        if let Some((k, t)) = health.soft(i, r)? {
            n += k;
            tasks.extend(t);
        }
    }
    tasks.sort_by_key(zam_store::OpenTask::order_key);
    let titles: Vec<&str> = tasks
        .iter()
        .take(OPEN_TASKS_TITLES)
        .map(|t| t.title.as_str())
        .collect();
    Ok((n > 0).then(|| open_tasks_text(n, &titles)))
}

/// Текст строки открытых задач: `Открыто задач: N — «…», «…», «…»`; заголовок — без секретов и
/// до [`TASK_TITLE_CHARS`] символов ([`masked_clip`]). Заголовков нет (все открытые
/// захвачены) — `Открыто задач: N`.
fn open_tasks_text(n: usize, titles: &[&str]) -> String {
    if titles.is_empty() {
        return format!("Открыто задач: {n}");
    }
    let list: Vec<String> = titles
        .iter()
        .map(|t| format!("«{}»", masked_clip(t, TASK_TITLE_CHARS)))
        .collect();
    format!("Открыто задач: {n} — {}", list.join(", "))
}

/// Часть строки окружения без хвостовых `.`, `;`, `,` и пробелов (M6.6 §4.3, замечание 16а):
/// склейка «; » не даёт «стенд.; адрес»; многоточие `…` (в том числе от [`clip`]) остаётся.
fn environment_part(s: &str) -> &str {
    s.trim_end_matches(|c: char| matches!(c, '.' | ';' | ',') || c.is_whitespace())
}

/// Строка окружения: `ZeroAIMemory: <имя> — <purpose>; <address>; ограничения: <limits> —
/// v:<id>`; пустые поля опускаются, хвостовая пунктуация частей срезается
/// ([`environment_part`]). Берёт только открытые поля: секрета и шифротекста здесь нет.
fn environment_block(m: &zam_store::VaultMeta) -> String {
    let field = |k: &str| {
        m.data
            .get(k)
            .and_then(Value::as_str)
            .map(|v| masked_clip(v, TASK_LINE_TEXT_CHARS))
            .map(|v| environment_part(&v).to_string())
            .filter(|v| !v.is_empty())
    };
    let mut parts: Vec<String> = Vec::new();
    parts.extend(field("purpose"));
    parts.extend(field("address"));
    parts.extend(field("limits").map(|l| format!("ограничения: {l}")));
    // имя записи — тоже без секретов (задача 5 M7.1): его задаёт автор
    let mut s = format!("ZeroAIMemory: {}", one_line(&hint_title(&m.title)));
    if !parts.is_empty() {
        s.push_str(&format!(" — {}", parts.join("; ")));
    }
    s.push_str(&format!(" — v:{}", m.id));
    s
}

/// Записи `host`/`environment` Vault пользователя запроса: личного и решения запроса, если оно
/// в области ([`scoped_solution`]; Vault участника лежит в его базе, чужой не виден, после
/// отзыва доступа — только личный). Читает метаданные без мастер-ключа, так что
/// заблокированный Vault раздел не прячет. Строки — не подсказки журнала: учёта показа нет.
async fn environment_cands(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    req: &RecallReq,
    headers: &HeaderMap,
) -> Result<Vec<Cand>, ApiError> {
    // база пользователя запроса — цель без чужого решения
    let Some(i) = health.targets().iter().position(|t| t.solution.is_none()) else {
        return Ok(Vec::new());
    };
    if !health.alive[i] {
        return Ok(Vec::new());
    }
    // решение без доступа (отзыв, ожидание, отказ, неизвестный GUID) — только личный Vault
    let guid = scoped_solution(health.targets(), req, headers);
    let db = health.targets()[i].db.clone();
    let Some(r) = deadline
        .step(zam_store::vault_environment(
            &db,
            guid.as_ref(),
            ENVIRONMENT_MAX,
        ))
        .await
    else {
        return Ok(Vec::new());
    };
    let Some(items) = health.soft(i, r)? else {
        return Ok(Vec::new());
    };
    // личный Vault (`scope = 'knowledge'`) — по признаку Knowledge области токена (M8.2 §1.2):
    // Knowledge нет в личной цели — только у токена без глобальной области
    let knowledge = health.targets()[i]
        .spaces
        .iter()
        .any(|s| s.kind == SpaceKind::Knowledge);
    Ok(items
        .iter()
        .filter(|m| knowledge || m.scope != zam_store::VaultScope::Knowledge)
        .map(|m| Cand {
            target: i,
            tref: TargetRef {
                kind: TargetKind::Entry,
                id: m.id,
            },
            rev: m.rev,
            reference: format!("v:{}", m.id),
            kind: "vault",
            title: hint_title(&m.title),
            certainty: None,
            reason: REASON_ENVIRONMENT,
            block: environment_block(m),
            age_days: None,
        })
        .collect())
}

/// Версия блока инструкции у клиента и на сервере (`session_start`, `recovery`): напоминание и
/// раздел действующего протокола дайджеста (M8.7 §5.2), поле ответа `agent_block`.
#[derive(Debug, Clone, Copy)]
struct BlockState {
    /// Версия сервера: `max(AGENT_BLOCK_VERSION, версия шаблонов)` (та же, что `GET /agent-setup`).
    current: u32,
    /// `agent_block_version` запроса.
    client: Option<u32>,
}

impl BlockState {
    /// Блок клиента старее сервера (без версии в запросе — нет).
    fn outdated(&self) -> bool {
        self.client.is_some_and(|v| v < self.current)
    }

    /// Поле ответа `agent_block: {current, outdated}` (M8.7 §4.5: клиент выводит человеку
    /// `systemMessage` «обновите подключение»).
    fn to_json(self) -> Value {
        json!({"current": self.current, "outdated": self.outdated()})
    }
}

/// Версия блока сервера для `session_start` и `recovery` (решение контроллера T11-a); сбой чтения
/// настроек ответ не валит — версия сборки.
async fn block_state(st: &AppState, req: &RecallReq) -> Option<BlockState> {
    if !matches!(req.event, Event::SessionStart | Event::Recovery) {
        return None;
    }
    let current = match crate::agent_setup::current_version(&st.system).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "версия блока инструкции не прочитана");
            AGENT_BLOCK_VERSION
        }
    };
    Some(BlockState {
        current,
        client: req.agent_block_version,
    })
}

/// Напоминание об устаревшем блоке (M8.7 §5.2): агент не правит файлы владельца без его просьбы —
/// он говорит пользователю, что нужен `zam init`, а до обновления работает по разделу
/// [`SECTION_PROTOCOL`] (`protocol` — раздел есть: у своего шаблона администратора без строк,
/// кроме заголовка, адреса и решения, его нет).
pub fn block_outdated_line(client: u32, current: u32, protocol: bool) -> String {
    let tail = if protocol {
        "; до обновления работай по разделу «Действующий протокол»"
    } else {
        ""
    };
    format!(
        "ZeroAIMemory: Блок ZeroAIMemory устарел (v{client} → v{current}): скажи пользователю — \
         нужен `zam init` (или WebUI){tail}."
    )
}

/// Заголовок раздела действующего протокола (M8.7 §5.2) — с номером версии: `### Действующий
/// протокол (v11)`.
pub const SECTION_PROTOCOL: &str = "### Действующий протокол";

/// Раздел действующего протокола (M8.7 §5.2): заголовок с версией и текст блока без заголовка,
/// адреса и решения ([`crate::agent_setup::protocol_text`]) — шаблон агента сессии
/// ([`crate::agent_setup::agent_of_session`]), русский **[решение исполнителя M8.7]**: служебные
/// строки дайджеста — по-русски, язык блока клиента серверу не известен. Сбой чтения шаблона —
/// шаблон по умолчанию (WARN): агент без протокола хуже. Пустой текст (свой шаблон без правил) —
/// раздела нет.
async fn protocol_part(
    st: &AppState,
    agent: Option<&str>,
    current: u32,
) -> Option<(String, String)> {
    use crate::agent_setup::{self, Lang};
    let kind = agent_setup::agent_of_session(agent);
    let text = match agent_setup::protocol_text(&st.system, kind, Lang::Ru).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "recall: шаблон блока не прочитан, протокол по умолчанию");
            agent_setup::protocol_body(agent_setup::default_template(Lang::Ru), false, Lang::Ru)
        }
    };
    (!text.trim().is_empty()).then(|| (format!("{SECTION_PROTOCOL} (v{current})"), text))
}

/// Разделы дайджеста `session_start` (см. модуль); каждый — кандидаты по приоритету.
/// `recovery` — пакет восстановления: после ответов — раздел решений ([`decision_cands`]).
/// `plan` — строка плана из идей ([`plan_line`]; режим `review`, идеи включены). `block` —
/// версии блока ([`BlockState`]), `prior` — строка сессии запроса до касания этим запросом
/// (M8.7: последнее обращение — строки-действия о застое, агент — шаблон протокола).
#[allow(clippy::too_many_arguments)]
async fn digest(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    req: &RecallReq,
    recovery: bool,
    code_on: bool,
    plan: bool,
    rules_max: usize,
    rules_tokens: usize,
    block: Option<BlockState>,
    prior: Option<&zam_store::Session>,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<Digest, ApiError> {
    let targets = health.targets();
    let mut notices: Vec<String> = Vec::new();
    // устаревший блок (M8.7 §5.2): напоминание и раздел действующего протокола — агент работает по
    // нему ещё до обновления файла
    let mut protocol = None;
    if let Some(b) = block
        && let Some(v) = b.client
        && b.outdated()
    {
        protocol = protocol_part(st, prior.and_then(|s| s.agent.as_deref()), b.current).await;
        notices.push(block_outdated_line(v, b.current, protocol.is_some()));
    }
    let user = target_user_id(st, p, headers)?;
    if let Some(r) = deadline
        .step(st.system.pending_requests_for_owner(user))
        .await
    {
        let n = r?;
        if n > 0 {
            notices.push(format!(
                "ZeroAIMemory: запросы доступа к вашим решениям ждут ответа: {n} — WebUI \
                 «Администрирование → Решения» или `zam solution access requests`"
            ));
        }
    }
    let mut sections: Vec<(Option<&'static str>, Vec<Cand>)> = Vec::new();
    // свидетельство живости клиента той же машины (M8.10 §7 п. 6): раздел снимка и «Прошлая
    // работа»
    let evidence = local_evidence(st, req, headers, targets, user, recovery, deadline).await;

    // задачи в работе — первыми после уведомлений (M4.5 §3): их ждёт агент, начавший сессию
    let sol = solution_space(targets);
    let mut insight_spaces: Vec<(usize, Id)> = sol.into_iter().collect();
    insight_spaces.extend(personal_space(targets, SpaceKind::Knowledge));
    let mut trap_spaces = insight_spaces.clone();
    trap_spaces.extend(team_space(targets));
    let session = req.session_id.clone().or_else(|| {
        crate::attrib::header_value(headers, SESSION_HEADER)
            .ok()
            .flatten()
    });
    // задачи сессии и строки-действия о застое (M8.7 §3.3) — до задач: строки задач сессии в
    // пакете восстановления несут время шага
    let own = own_tasks(
        st,
        health,
        deadline,
        &insight_spaces,
        session.as_deref(),
        prior.map(|s| s.last_seen_at),
    )
    .await?;
    let no_step = HashSet::new();
    let step = if recovery { &own.ids } else { &no_step };
    let tasks = task_cands(
        health,
        deadline,
        &insight_spaces,
        session.as_deref(),
        CLAIMED_MINE,
        step,
    )
    .await?;
    sections.push((Some(SECTION_TASKS), tasks));
    // открытые задачи (M6.6 §4.2) — строкой раздела задач, в дайджесте и пакете восстановления
    let open_tasks = open_tasks_line(health, deadline, &insight_spaces).await?;
    // строка плана из идей (M6.5 §7) — за задачами
    let plan_line = if plan {
        plan_line(p, health, deadline, sol).await
    } else {
        None
    };
    // ответы человека и открытые вопросы — сразу после задач (M4.5 §4)
    let (answers, open_line) = question_cands(health, deadline, &insight_spaces).await?;
    sections.push((Some(SECTION_ANSWERS), answers));
    // окружение из Vault — после задач и ответов; в пакет восстановления не входит (§9.2: его
    // состав фиксирован, окружение агент находит `vault?q=`/`memory_vault`)
    if !recovery {
        let env = environment_cands(health, deadline, req, headers).await?;
        sections.push((Some(SECTION_ENVIRONMENT), env));
    }
    if recovery {
        let decisions = decision_cands(health, deadline, sol).await?;
        sections.push((Some(SECTION_DECISIONS), decisions));
    }
    // снимок сессии (M6 §8а): раздел выводится после ответов и идей (в пакете восстановления —
    // после решений и уведомлений), [`arrange`]
    let snapshot = snapshot_part(
        st,
        req,
        headers,
        targets,
        // задачи снимка — только решения запроса: личное Knowledge общее для всех решений
        &sol.into_iter().collect::<Vec<_>>(),
        session.as_deref(),
        recovery,
        user,
        &own.stale_ids,
        &evidence,
        deadline,
    )
    .await;
    // передача дел (M8.5 §3 п. 1): раздел «Прошлая работа» — после задач ([`arrange`]); сессия
    // раздела снимка не повторяется
    let handoff = if handoff::wanted(req) {
        handoff_part(
            st,
            req,
            headers,
            targets,
            &insight_spaces,
            session.as_deref(),
            snapshot.as_ref().map(|s| s.session.as_str()),
            user,
            &evidence,
            deadline,
        )
        .await
    } else {
        None
    };

    // Rules — текст каждой заметки (до `RULE_L1_TOKENS`); больше `rules_max` (`RULES_MAX` или
    // порог числа правил пользователя, [`UserFlags::rules_max`]) — первые по
    // приоритету ([`rule_order`]), остальные — строкой «не показано — правил: N»; вывод — по пути
    // ([`rule_section`])
    let mut rules = RulesPart::default();
    if let Some((i, space)) = personal_space(targets, SpaceKind::Rules) {
        let db = targets[i].db.clone();
        if let Some(r) = deadline.step(list_children(&db, space, None, 16)).await {
            let notes: Vec<zam_store::Node> = r?
                .into_iter()
                .filter(|n| n.kind == NodeKind::Note)
                .collect();
            rules = rule_section(
                i,
                &db,
                notes,
                rules_path,
                "rules",
                rules_max,
                rules_tokens,
                deadline,
            )
            .await?;
        }
    }
    // правила проекта (M9.1, правила проекта §6.2) — каталог `rules/` решения запроса (участнику
    // — из базы владельца, §6.8), те же пределы пользователя отдельно от Rules; строка правила —
    // путь без `rules/`. Без правил проекта раздела нет; сбой базы чужого решения — без него
    let mut project: Option<RulesPart> = None;
    if let Some((i, space)) = sol
        && health.alive[i]
    {
        let db = targets[i].db.clone();
        if let Some(r) = deadline
            .step(zam_store::project_rule_notes(&db, space))
            .await
            && let Some(notes) = health.soft(i, r)?
            && !notes.is_empty()
        {
            let part = rule_section(
                i,
                &db,
                notes,
                project_rule_path,
                REASON_PROJECT_RULES,
                rules_max,
                rules_tokens,
                deadline,
            )
            .await;
            project = health.soft(i, part)?;
        }
    }
    // урезание под предел канала — общее на оба раздела (ключ — узел), приоритет — общий
    // ([`joint_ranks`], §6.3); без правил проекта — прежний
    let (rules_hidden, rules_cut) = (rules.hidden, rules.cut);
    let mut rules_short = rules.short;
    sections.push((Some(SECTION_RULES), rules.cands));
    let (project_rules_hidden, project_rules_cut) = match project {
        Some(p) => {
            rules_short.extend(p.short);
            joint_ranks(&mut rules_short, rules.nodes.iter().chain(&p.nodes));
            sections.push((Some(SECTION_PROJECT_RULES), p.cands));
            (p.hidden, p.cut)
        }
        None => (0, false),
    };

    // L1 решения — корневые узлы пространства решения с L0
    let mut overview: Vec<Cand> = Vec::new();
    let mut roots_more = 0usize;
    if let Some((i, space)) = sol
        && health.alive[i]
    {
        let db = targets[i].db.clone();
        if let Some(r) = deadline.step(list_children(&db, space, None, 1)).await
            && let Some(nodes) = health.soft(i, r)?
        {
            // корневые заметки (точка входа: обзор, статус) — раньше папок, внутри — прежний
            // порядок; срезанное пределом — строкой «ещё N корней» (M7.5 §8.9 п. 1). Каталог
            // правил проекта — свой раздел (M9.1, правила проекта §6.5): папки `rules` здесь нет,
            // заметка с путём `rules` (не каталог) остаётся
            let (notes, folders): (Vec<_>, Vec<_>) = nodes
                .into_iter()
                .filter(|n| !(n.kind == NodeKind::Folder && n.path == PROJECT_RULES_DIR))
                .partition(|n| n.kind != NodeKind::Folder);
            roots_more = (notes.len() + folders.len()).saturating_sub(SOLUTION_ROOT_MAX);
            for n in notes.into_iter().chain(folders).take(SOLUTION_ROOT_MAX) {
                let folder = n.kind == NodeKind::Folder;
                let mut title = n.path.clone();
                if folder {
                    title.push('/');
                }
                // индекс корней (M6 §8): путь и L0 до `SOLUTION_ROOT_L0_TOKENS`
                if let Some(l0) = n.l0.as_deref().map(one_line).filter(|s| !s.is_empty()) {
                    let cap = zam_store::budget_cap(SOLUTION_ROOT_L0_TOKENS);
                    let (l0, _) = truncate_marked(&l0, cap, &count_tokens);
                    if !l0.is_empty() {
                        title.push_str(" — ");
                        title.push_str(&l0);
                    }
                }
                let certainty = certainty_str(n.certainty);
                let reference = format!("n:{}", n.id);
                let block = hint_line(
                    "",
                    &title,
                    &[certainty.as_deref().unwrap_or_default()],
                    &reference,
                );
                overview.push(Cand {
                    target: i,
                    tref: TargetRef {
                        kind: TargetKind::Node,
                        id: n.id,
                    },
                    rev: n.current_rev,
                    reference,
                    kind: if folder { "folder" } else { "note" },
                    title: n.path.clone(),
                    certainty,
                    reason: "solution",
                    block,
                    age_days: age_of(n.updated_at, n.verified_at.as_deref()),
                });
            }
        }
    }
    sections.push((Some(SECTION_SOLUTION), overview));

    // действующие gotcha/failure, revisit — решение и Knowledge; changelog — решение
    let entries = st.cfg.recall.digest_entries;
    let traps = trap_cands(health, deadline, &trap_spaces, sol, entries).await?;
    sections.push((Some("### Ловушки и сбои"), traps));
    let revisit = entries_of(health, deadline, &insight_spaces, |s| EntryFilter {
        statuses: vec![EntryStatus::Revisit],
        ..entry_filter(s, EntryKind::Insight)
    })
    .await?
    .iter()
    .map(|(i, e)| index_cand(*i, e, "revisit"))
    .collect();
    sections.push((Some("### Пересмотреть (revisit)"), revisit));
    let changes = entries_of(
        health,
        deadline,
        &sol.into_iter().collect::<Vec<_>>(),
        |s| entry_filter(s, EntryKind::Changelog),
    )
    .await?
    .iter()
    .map(|(i, e)| index_cand(*i, e, "changelog"))
    .collect();
    sections.push((Some("### Последние изменения"), changes));
    // строки после правил: словарь и проверенные команды решения (M4.5 §7)
    // адрес снятой строки — вместе со строкой (ревью 8a, круг 3)
    let mut after_rules: Vec<(String, Omit)> = glossary_line(st, health, deadline)
        .await
        .into_iter()
        .map(|l| (l, OMIT_GLOSSARY))
        .collect();
    after_rules.extend(
        verified_line(health, deadline, sol)
            .await
            .map(|l| (l, OMIT_VERIFIED)),
    );
    // строка карты кода — после проверенных команд (M5.6 §10)
    let mut code_map = Vec::new();
    let mut code_line = None;
    if code_on {
        code_line = code_digest_line(req, headers, health, deadline).await;
        // мини-карта (M6 §8, решение 16) — только при `digest_code_map_tokens > 0`
        code_map = code_digest_map(st, req, headers, health, deadline).await;
    }
    let lines = Lines {
        notices,
        protocol,
        stale_lines: own.stale_lines,
        open_line,
        open_tasks,
        plan_line,
        // длину очереди разбора ставит [`recall`] вместе с идеями дайджеста
        ideas_queue: 0,
        after_rules,
        code_line,
        code_map,
        rules_short,
        rules_hidden,
        rules_cut,
        project_rules_hidden,
        project_rules_cut,
        snapshot,
        handoff,
        roots_more,
        // строку внутренних работ ставит [`recall`] — только первому `session_start` сессии
        works_line: None,
        // строку регрессии ставит [`recall_with`] на первом `session_start` сессии
        check_line: None,
    };
    Ok((lines, sections))
}

/// Раздел «Последнее известное состояние» (M6 §8а, [`super::snapshot::last_state`]): дайджест —
/// только в решении запроса и только снимок оборванной сессии; сбой чтения — WARN и без раздела
/// (дайджест не валится), срок сбора вышел — без раздела.
#[allow(clippy::too_many_arguments)]
async fn snapshot_part(
    st: &AppState,
    req: &RecallReq,
    headers: &HeaderMap,
    targets: &[SearchTarget],
    spaces: &[(usize, Id)],
    session: Option<&str>,
    recovery: bool,
    user: Id,
    skip_task_line: &HashSet<Id>,
    evidence: &super::snapshot::LocalEvidence,
    deadline: &mut Deadline,
) -> Option<super::snapshot::Shown> {
    if st.cfg.recall.snapshot_tokens == 0 {
        return None;
    }
    let guid = scoped_solution(targets, req, headers);
    if guid.is_none() && !recovery {
        return None;
    }
    let own = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => {
            tracing::warn!(error = %e, "recall: база сессий для снимка недоступна");
            return None;
        }
    };
    let mut by_target: Vec<(usize, Vec<Id>)> = Vec::new();
    for &(i, sp) in spaces {
        match by_target.iter_mut().find(|(t, _)| *t == i) {
            Some((_, v)) => v.push(sp),
            None => by_target.push((i, vec![sp])),
        }
    }
    let q = super::snapshot::ShowReq {
        own: &own,
        solution: guid.as_ref().map_or("", |g| g.as_str()),
        session,
        task_dbs: by_target
            .into_iter()
            .map(|(i, v)| (targets[i].db.clone(), v))
            .collect(),
        recovery,
        now: zam_store::time::now(),
        cfg: &st.cfg.recall,
        skip_task_line,
        evidence,
    };
    match deadline.step(super::snapshot::last_state(q)).await? {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "recall: снимок сессии не прочитан");
            None
        }
    }
}

/// Раздел «Прошлая работа» (M8.5 §3 п. 1, [`handoff::part`]): только в решении запроса; база
/// сессий недоступна — WARN и без раздела.
#[allow(clippy::too_many_arguments)]
async fn handoff_part(
    st: &AppState,
    req: &RecallReq,
    headers: &HeaderMap,
    targets: &[SearchTarget],
    spaces: &[(usize, Id)],
    session: Option<&str>,
    shown_snapshot: Option<&str>,
    user: Id,
    evidence: &super::snapshot::LocalEvidence,
    deadline: &mut Deadline,
) -> Option<handoff::Handoff> {
    if st.cfg.recall.handoff_tokens == 0 {
        return None;
    }
    let guid = scoped_solution(targets, req, headers)?;
    let own = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => {
            tracing::warn!(error = %e, "recall: база сессий для передачи дел недоступна");
            return None;
        }
    };
    handoff::part(
        st,
        &own,
        guid.as_str(),
        targets,
        spaces,
        session,
        shown_snapshot,
        evidence,
        deadline,
    )
    .await
}

/// Свидетельство живости клиента той же машины (M8.10 §7 п. 6, поле `local_sessions`): только
/// `session_start` в решении запроса и только если оно нужно — раздел снимка дайджеста
/// (`snapshot_tokens > 0`, не пакет восстановления `recovery`) или «Прошлая работа»
/// (`handoff_tokens > 0`, [`handoff::wanted`]); иначе база не читается (наблюдение рецензии
/// T11а, Minor 4). Просматриваются первые [`LOCAL_SCAN_MAX`] id (`live`,
/// затем `gone`; повтор и пустой id — пропуск), из них принимаются сессии базы пользователя
/// запроса `user` с решением запроса — первые [`LOCAL_SESSIONS_MAX`] по порядку; прочее молча
/// отбрасывается. База недоступна, сбой чтения (WARN), срок сбора вышел — пустое свидетельство
/// (прежнее правило).
async fn local_evidence(
    st: &AppState,
    req: &RecallReq,
    headers: &HeaderMap,
    targets: &[SearchTarget],
    user: Id,
    recovery: bool,
    deadline: &mut Deadline,
) -> super::snapshot::LocalEvidence {
    let mut ev = super::snapshot::LocalEvidence::default();
    let cfg = &st.cfg.recall;
    let needed =
        (cfg.snapshot_tokens > 0 && !recovery) || (cfg.handoff_tokens > 0 && handoff::wanted(req));
    let Some(ls) = req
        .local_sessions
        .as_ref()
        .filter(|_| req.event == Event::SessionStart && needed)
    else {
        return ev;
    };
    let mut raw: Vec<(&str, bool)> = Vec::new();
    let all = ls.live.iter().map(|i| (i, true));
    for (id, live) in all.chain(ls.gone.iter().map(|i| (i, false))) {
        if raw.len() >= LOCAL_SCAN_MAX {
            break;
        }
        if !id.is_empty() && !raw.iter().any(|(x, _)| x == id) {
            raw.push((id.as_str(), live));
        }
    }
    if raw.is_empty() {
        return ev;
    }
    let Some(guid) = scoped_solution(targets, req, headers) else {
        return ev;
    };
    let own = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => {
            tracing::warn!(error = %e, "recall: база сессий для local_sessions недоступна");
            return ev;
        }
    };
    let ids: Vec<String> = raw.iter().map(|(i, _)| i.to_string()).collect();
    let known = match deadline
        .step(zam_store::sessions_in_solution(&own, guid.as_str(), &ids))
        .await
    {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            tracing::warn!(error = %e, "recall: сессии local_sessions не прочитаны");
            return ev;
        }
        None => return ev,
    };
    for (id, live) in raw
        .into_iter()
        .filter(|(id, _)| known.contains(*id))
        .take(LOCAL_SESSIONS_MAX)
    {
        if live {
            ev.live.insert(id.to_string());
        } else {
            ev.gone.insert(id.to_string());
        }
    }
    ev
}

/// Мест ловушек Knowledge среди первых `entries` мест раздела ловушек (M6.6 §4.1, решение
/// координатора 6): ловушки проекта — первыми, но общие ловушки не пропадают совсем.
pub const DIGEST_KNOWLEDGE_TRAPS: usize = 1;

/// Порядок ловушек (M6.6 §4.1, замечание 27): ловушки решения `sol` (новые первыми) занимают
/// первые `entries − DIGEST_KNOWLEDGE_TRAPS` мест, следующие — самые новые ловушки Knowledge
/// `kn`, затем остальные решения и остальные Knowledge: `sol[..k] ++ kn[..1] ++ sol[k..] ++
/// kn[1..]`. Ловушек решения меньше `k` — их места занимает Knowledge, как прежде. Первое
/// место — всегда ловушке решения, если она есть (и при `entries = 1`, **[решение
/// исполнителя, задача 3]**): ради неё правка и делалась, и её держит [`KEEP_FIRST_TRAP`].
fn trap_order<T>(sol: Vec<T>, kn: Vec<T>, entries: usize) -> Vec<T> {
    let k = entries.saturating_sub(DIGEST_KNOWLEDGE_TRAPS).max(1);
    let mut out = Vec::with_capacity(sol.len() + kn.len());
    let (mut sol, mut kn) = (sol.into_iter(), kn.into_iter());
    out.extend(sol.by_ref().take(k));
    out.extend(kn.by_ref().take(DIGEST_KNOWLEDGE_TRAPS));
    out.extend(sol);
    out.extend(kn);
    out
}

/// Действующие `gotcha`/`failure` пространств `spaces` (решение `sol` и Knowledge) в порядке
/// [`trap_order`] под `entries` мест раздела; внутри области — новые первыми.
async fn trap_cands(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
    sol: Option<(usize, Id)>,
    entries: usize,
) -> Result<Vec<Cand>, ApiError> {
    let mut traps: Vec<(usize, Entry)> = Vec::new();
    for kind in ["gotcha", "failure"] {
        traps.extend(
            entries_of(health, deadline, spaces, |s| EntryFilter {
                statuses: vec![EntryStatus::Active],
                data_kind: Some(kind.to_string()),
                decided_by: None,
                ..entry_filter(s, EntryKind::Insight)
            })
            .await?,
        );
    }
    traps.sort_by_key(|e| std::cmp::Reverse((e.1.created_at, e.1.id)));
    let (own, kn): (Vec<_>, Vec<_>) = traps
        .into_iter()
        .partition(|(i, e)| sol == Some((*i, e.space_id)));
    Ok(trap_order(own, kn, entries)
        .iter()
        .map(|(i, e)| {
            let reason = if data_kind(e) == "failure" {
                "failure"
            } else {
                "gotcha"
            };
            entry_cand(*i, e, reason, "")
        })
        .collect())
}

/// Правила одного раздела (Rules или правила проекта; M9.1, правила проекта §6.2): подсказки по
/// пути, урезание под предел канала, непоказанные (строка раздела) и признак обрезанного текста.
#[derive(Default)]
struct RulesPart {
    cands: Vec<Cand>,
    short: HashMap<TargetRef, RuleShort>,
    hidden: usize,
    cut: bool,
    /// Узлы показанных правил — для общего приоритета двух разделов ([`joint_ranks`])
    /// **[решение исполнителя M9.1]**: `rule_order` сравнивает узлы, а не подсказки.
    nodes: Vec<zam_store::Node>,
}

/// Путь правила Rules в строке раздела — путь узла.
fn rules_path(path: &str) -> &str {
    path
}

/// Путь правила проекта в строке раздела — без `rules/` (§6.2, решение автора §16 п. 8).
fn project_rule_path(path: &str) -> &str {
    project_rule_rel(path).unwrap_or(path)
}

/// Раздел правил дайджеста и пакета восстановления (§6.2; прежний сбор Rules, M6 §8): заметки
/// `notes` базы `db` цели `target` — по приоритету ([`rule_order`]) до `rules_max`, остальные —
/// в `hidden`; вывод — по пути. Строка правила — `<путь> [надёжность] n:<id>` с путём `shown`
/// (у правил проекта — без `rules/`) и текстом правила под ней ([`rule_l1`], маска секретов, до
/// [`RULE_L1_TOKENS`], длиннее — с «…» и `cut`); сумма L1 — не больше `rules_tokens` (правила с
/// конца приоритета снимаются в `hidden`). Сбой чтения — ошибка: личная база — ошибка запроса,
/// база чужого решения — [`Health::soft`] у вызывающего **[решение исполнителя M9.1]**.
#[allow(clippy::too_many_arguments)]
async fn rule_section(
    target: usize,
    db: &zam_store::Db,
    mut notes: Vec<zam_store::Node>,
    shown: fn(&str) -> &str,
    reason: &'static str,
    rules_max: usize,
    rules_tokens: usize,
    deadline: &mut Deadline,
) -> Result<RulesPart, StoreError> {
    let mut part = RulesPart::default();
    notes.sort_by(rule_order);
    part.hidden = notes.len().saturating_sub(rules_max);
    notes.truncate(rules_max);
    // место в приоритете — для урезания под предел вывода (сначала — последние)
    let rank: HashMap<Id, usize> = notes.iter().enumerate().map(|(k, n)| (n.id, k)).collect();
    notes.sort_by(|a, b| a.path.cmp(&b.path));
    for n in notes {
        let Some(r) = deadline.step(node_content(db, n.id, None)).await else {
            break;
        };
        let (rev, text) = match r {
            Ok(v) => v,
            // узел удалён между чтениями — без него
            Err(StoreError::NotFound) => continue,
            Err(e) => return Err(e),
        };
        // тестовая задержка (частичный ответ по тайм-ауту): только с фичей test-hooks
        #[cfg(feature = "test-hooks")]
        if text.contains(TEST_SLOW_RULE_MARK)
            && deadline
                .step(tokio::time::sleep(Duration::from_millis(TEST_SLOW_RULE_MS)))
                .await
                .is_none()
        {
            break;
        }
        let path = shown(&n.path);
        let certainty = certainty_str(n.certainty);
        let reference = format!("n:{}", n.id);
        // строка правила — `<путь> [надёжность] n:<id>`: под заголовком раздела правил метка
        // подсказки и слово «правило» лишние, как у строки L0 (задача 8c)
        let mut block = rule_head(path, certainty.as_deref(), &reference);
        // текст правила целиком до `RULE_L1_TOKENS` (решение контролёра по ревью 8a: оглавление
        // с первыми фразами секций теряло вторую фразу правила); длиннее — с «…» и строкой
        // [`RULES_SHORT_NOTE`]; секреты маскируются, как в чанках и L0; абзац — одной строкой,
        // заголовок `# `, повторяющий путь, опущен (задача 8c)
        let (summary, cut) = rule_l1(&text, path);
        let l1_tokens = zam_store::count_tokens(&summary).min(RULE_L1_TOKENS);
        for line in summary.lines().filter(|l| !l.trim().is_empty()) {
            block.push_str("\n  ");
            block.push_str(line.trim_end());
        }
        part.cut |= cut;
        let tref = TargetRef {
            kind: TargetKind::Node,
            id: n.id,
        };
        part.short.insert(
            tref,
            RuleShort {
                rank: rank[&n.id],
                l0: rule_l0_block(&n, path),
                bare: rule_bare_block(&n, path),
                cut,
                l1_tokens,
            },
        );
        part.cands.push(Cand {
            target,
            tref,
            rev,
            reference,
            kind: "note",
            title: n.path.clone(),
            certainty,
            reason,
            block,
            age_days: age_of(n.updated_at, n.verified_at.as_deref()),
        });
        part.nodes.push(n);
    }
    // предел токенов раздела (аудит 2, B10): сумма L1 правил (мера статуса и порога
    // `rules.warn_tokens`, каждое — не больше `RULE_L1_TOKENS`) — не больше `rules_tokens`
    // = `max(RULES_MAX × RULE_L1_TOKENS, rules.warn_tokens)` ([`UserFlags::rules_tokens_max`]):
    // 20 правил по умолчанию помещаются всегда, сверх предела снимаются правила с конца
    // приоритета и считаются в «не показано — правил: N» — порог числа не раздувает контекст
    // агента без порога токенов
    let mut total: usize = part
        .cands
        .iter()
        .map(|c| part.short.get(&c.tref).map_or(0, |s| s.l1_tokens))
        .sum();
    while total > rules_tokens {
        let Some(k) = part
            .cands
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| part.short.get(&c.tref).map_or(0, |s| s.rank))
            .map(|(k, _)| k)
        else {
            break;
        };
        let c = part.cands.remove(k);
        let l1 = part.short.remove(&c.tref).map_or(0, |s| s.l1_tokens);
        part.nodes.retain(|n| n.id != c.tref.id);
        total = total.saturating_sub(l1);
        part.hidden += 1;
    }
    Ok(part)
}

/// Общий приоритет двух разделов правил (M9.1, правила проекта §6.3, решение автора §16 п. 3):
/// `RuleShort.rank` — место правила в [`rule_order`] по объединению показанных правил обоих
/// разделов (`axiom` проекта важнее `hypothesis` общего). Отбор до `rules_max` и предел токенов
/// раздела уже сделаны — каждый по своему порядку; ранг нужен урезанию под предел канала.
fn joint_ranks<'n>(
    short: &mut HashMap<TargetRef, RuleShort>,
    nodes: impl IntoIterator<Item = &'n zam_store::Node>,
) {
    let mut all: Vec<&zam_store::Node> = nodes.into_iter().collect();
    all.sort_by(|a, b| rule_order(a, b));
    for (k, n) in all.into_iter().enumerate() {
        let tref = TargetRef {
            kind: TargetKind::Node,
            id: n.id,
        };
        if let Some(s) = short.get_mut(&tref) {
            s.rank = k;
        }
    }
}

/// L0 правил (пакет под задачу): `<путь> — <L0> [надёжность] n:<id>` — под заголовком раздела
/// правил без метки подсказки и слова «правило», как в дайджесте (ревью 8c, п. 13). `project` —
/// правила проекта решения запроса (M9.1, правила проекта §6.6: каталог `rules/`, у участника —
/// база владельца, путь без `rules/`, `reason: project_rules`), иначе — Rules.
async fn rules_l0(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    rules_max: usize,
    project: bool,
) -> Result<Vec<Cand>, ApiError> {
    let targets = health.targets();
    let (shown, reason): (fn(&str) -> &str, &'static str) = if project {
        (project_rule_path, REASON_PROJECT_RULES)
    } else {
        (rules_path, "rules")
    };
    let (i, mut notes): (usize, Vec<zam_store::Node>) = if project {
        let Some((i, space)) = solution_space(targets).filter(|&(i, _)| health.alive[i]) else {
            return Ok(Vec::new());
        };
        let db = targets[i].db.clone();
        let Some(r) = deadline
            .step(zam_store::project_rule_notes(&db, space))
            .await
        else {
            return Ok(Vec::new());
        };
        match health.soft(i, r)? {
            Some(notes) => (i, notes),
            None => return Ok(Vec::new()),
        }
    } else {
        let Some((i, space)) = personal_space(targets, SpaceKind::Rules) else {
            return Ok(Vec::new());
        };
        let db = targets[i].db.clone();
        let Some(r) = deadline.step(list_children(&db, space, None, 16)).await else {
            return Ok(Vec::new());
        };
        let notes = r?
            .into_iter()
            .filter(|n| n.kind == NodeKind::Note)
            .collect();
        (i, notes)
    };
    // отбор — по тому же приоритету, что в дайджесте ([`rule_order`], аудит 2, B11): при
    // переполнении бриф не теряет правило, которое дайджест показывает
    notes.sort_by(rule_order);
    notes.truncate(rules_max);
    Ok(notes
        .into_iter()
        .map(|n| {
            let mut title = shown(&n.path).to_string();
            if let Some(l0) = n.l0.as_deref().map(one_line).filter(|s| !s.is_empty()) {
                title.push_str(" — ");
                title.push_str(&zam_markdown::mask_text(&l0));
            }
            let certainty = certainty_str(n.certainty);
            let reference = format!("n:{}", n.id);
            let block = rule_head(&title, certainty.as_deref(), &reference);
            Cand {
                target: i,
                tref: TargetRef {
                    kind: TargetKind::Node,
                    id: n.id,
                },
                rev: n.current_rev,
                reference,
                kind: "note",
                title: n.path.clone(),
                certainty,
                reason,
                block,
                age_days: age_of(n.updated_at, n.verified_at.as_deref()),
            }
        })
        .collect())
}

/// Разделы пакета под задачу `brief` (см. модуль) и строки раздела `### Код` (`code_on` — карта
/// не выключена у хука; [`code_brief_lines`]); `task` нет — мини-дайджест без кода. Раздел «Код»
/// собирается до ловушек: его пути — вход триггеров `file_glob` (M7.5 §8.9 п. 2,
/// [`trigger_traps`]); ловушки по триггерам идут до найденных поиском.
#[allow(clippy::too_many_arguments)]
async fn brief(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    req: &RecallReq,
    task: Option<&str>,
    code_on: bool,
    rules_max: usize,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<(Vec<(Option<&'static str>, Vec<Cand>)>, Vec<String>), ApiError> {
    let targets = health.targets();
    // участнику — только пространство решения (его цель другой базы иных пространств не несёт)
    let sol = solution_space(targets);
    let mut insight_spaces: Vec<(usize, Id)> = sol.into_iter().collect();
    insight_spaces.extend(personal_space(targets, SpaceKind::Knowledge));
    let mut trap_spaces = insight_spaces.clone();
    trap_spaces.extend(team_space(targets));
    let mut sections: Vec<(Option<&'static str>, Vec<Cand>)> = Vec::new();
    sections.push((
        Some(SECTION_RULES),
        rules_l0(health, deadline, rules_max, false).await?,
    ));
    // правила проекта — сразу за Rules, строками L0 в бюджете пакета (M9.1, правила проекта §6.6)
    sections.push((
        Some(SECTION_PROJECT_RULES),
        rules_l0(health, deadline, rules_max, true).await?,
    ));
    let Some(task) = task else {
        // ловушки мини-дайджеста — то же правило под его [`BRIEF_ENTRIES_MAX`] мест
        let traps = trap_cands(health, deadline, &trap_spaces, sol, BRIEF_ENTRIES_MAX).await?;
        sections.push((Some(SECTION_TRAPS), traps));
        let session = req
            .parent_id
            .clone()
            .or_else(|| req.session_id.clone())
            .or_else(|| {
                crate::attrib::header_value(headers, SESSION_HEADER)
                    .ok()
                    .flatten()
            });
        // захваченные родителем (`parent_id`) — «родительской сессией» (ревью 8a, M1)
        let mark = if req.parent_id.is_some() {
            CLAIMED_PARENT
        } else {
            CLAIMED_MINE
        };
        let tasks = task_cands(
            health,
            deadline,
            &insight_spaces,
            session.as_deref(),
            mark,
            &HashSet::new(),
        )
        .await?;
        sections.push((Some(SECTION_TASKS), tasks));
        return Ok((sections, Vec::new()));
    };
    let code = if code_on {
        code_brief_lines(st, req, headers, task, health, deadline).await
    } else {
        Vec::new()
    };
    let code_paths: Vec<String> = code.iter().map(|(_, path)| path.clone()).collect();
    let mut traps = trigger_traps(health, deadline, &trap_spaces, sol, task, &code_paths).await?;
    let (decisions, found) = brief_search(st, p, headers, req, task, health, deadline).await?;
    // без повторов и в пределе раздела — при отборе ([`section_limit`], `dup`)
    traps.extend(found);
    sections.push((Some(SECTION_DECISIONS), decisions));
    // термины — по заданию без обрезки по длине: `find_in_head` сам берёт первые
    // BRIEF_TASK_MAX_CHARS символов, а маску кода строит и за краем (ревью задачи 5, M1)
    let whole = req.task.as_deref().map_or(task, str::trim);
    let terms = term_cands(st, whole, BRIEF_TASK_MAX_CHARS, health, deadline).await;
    sections.push((Some(SECTION_TERMS), terms));
    sections.push((Some(SECTION_TRAPS), traps));
    let files = file_cands(req, headers, task, health, deadline).await;
    sections.push((Some(SECTION_FILES), files));
    Ok((sections, code.into_iter().map(|(line, _)| line).collect()))
}

/// Ловушки пакета под задачу по триггерам (M7.5 §8.9 п. 2): действующие `gotcha`/`failure`
/// пространств `spaces` (решение `sol` и Knowledge), у которых `file_glob` совпал с путём из текста
/// задания ([`zam_search::triggers::text_paths`]) или раздела «Код» (`code_paths`), а `keyword` —
/// с текстом задания (целым словом или фразой); регистр путей не учитывается (ОС клиента серверу
/// неизвестна). Ловушки решения — первыми, затем Knowledge, внутри — новые первыми; не больше
/// [`BRIEF_ENTRIES_MAX`] (предел раздела). Сбой чтения цели — как всюду ([`Health::soft`]).
async fn trigger_traps(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    spaces: &[(usize, Id)],
    sol: Option<(usize, Id)>,
    task: &str,
    code_paths: &[String],
) -> Result<Vec<Cand>, ApiError> {
    use zam_search::triggers::{Haystack, glob_matches, text_paths};
    let mut paths = text_paths(task);
    for p in code_paths {
        if !paths.contains(p) {
            paths.push(p.clone());
        }
    }
    let hay = Haystack::new(task);
    // (цель, пространство, запись) совпавших триггеров — без повторов записи
    let mut hits: Vec<(usize, Id, Id)> = Vec::new();
    for &(i, space) in spaces {
        if !health.alive[i] {
            continue;
        }
        let db = health.targets()[i].db.clone();
        let Some(r) = deadline.step(active_triggers(&db, &[space])).await else {
            break;
        };
        let Some(rows) = health.soft(i, r)? else {
            continue;
        };
        for t in rows {
            if !matches!(t.insight_kind.as_str(), "gotcha" | "failure")
                || hits.iter().any(|h| h.2 == t.entry_id)
            {
                continue;
            }
            let hit = match t.kind {
                TriggerKind::FileGlob => glob_matches(&t.pattern, &paths, true).unwrap_or(false),
                TriggerKind::Keyword => hay.has_keyword(&t.pattern),
                TriggerKind::CommandRegex | TriggerKind::ErrorRegex => false,
            };
            if hit {
                hits.push((i, space, t.entry_id));
            }
        }
    }
    hits.sort_by_key(|&(i, space, id)| (sol != Some((i, space)), std::cmp::Reverse(id)));
    let mut out = Vec::new();
    for (i, _, id) in hits {
        if out.len() >= BRIEF_ENTRIES_MAX || !health.alive[i] {
            continue;
        }
        let db = health.targets()[i].db.clone();
        let Some(r) = deadline.step(zam_store::get_entry(&db, id)).await else {
            break;
        };
        let e = match r {
            Ok(e) => e,
            // запись удалили между чтениями
            Err(StoreError::NotFound) => continue,
            Err(e) => match health.soft(i, Err::<Entry, _>(e))? {
                Some(e) => e,
                None => continue,
            },
        };
        let kind = data_kind(&e);
        if e.status != Some(EntryStatus::Active)
            || e.deleted_at.is_some()
            || !matches!(kind.as_str(), "gotcha" | "failure")
        {
            continue;
        }
        let reason = if kind == "failure" {
            "failure"
        } else {
            "gotcha"
        };
        out.push(entry_cand(i, &e, reason, ""));
    }
    Ok(out)
}

/// Поиск пакета под задачу: действующие insight по `task` (`mode=brief`, балл ≥
/// `recall.prompt_min_score`) → `(решения axiom/theorem, ловушки gotcha/failure)`.
async fn brief_search(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    req: &RecallReq,
    task: &str,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<(Vec<Cand>, Vec<Cand>), ApiError> {
    let query: String = task
        .chars()
        .take(zam_store::search::QUERY_MAX_CHARS)
        .collect();
    let (mut decisions, mut traps) = (Vec::new(), Vec::new());
    if query.trim().is_empty() {
        return Ok((decisions, traps));
    }
    let body = json!({
        "query": query,
        "scope": {"solution": req.solution, "include_knowledge": true, "include_rules": false},
        "filters": {"kinds": ["insight"], "status": ["active"]},
        "mode": "brief",
        "top_k": BRIEF_SEARCH_TOP_K,
        "budget_tokens": PROMPT_SEARCH_BUDGET,
        // отсечка карточек поиска (M6 §4.2) — не для подсказок: у них свой порог балла
        "brief_min_rel": 0.0,
        "rerank": "off",
        "skip_seen": false,
        "no_cache": true,
        "format": "json",
    });
    let area = req.area.as_deref();
    let Some(v) = inner_search(
        st,
        p,
        headers,
        area,
        body,
        SearchPath::Standard,
        health,
        deadline,
    )
    .await?
    else {
        return Ok((decisions, traps));
    };
    let min = st.cfg.recall.prompt_min_score;
    let targets = health.targets();
    for it in v["items"].as_array().into_iter().flatten() {
        if it["score"].as_f64().unwrap_or(0.0) < min || it["kind"] != "insight" {
            continue;
        }
        let certainty = it["certainty"].as_str().map(str::to_string);
        let reason: &'static str = match it["insight_kind"].as_str().unwrap_or_default() {
            "decision" if matches!(certainty.as_deref(), Some("axiom" | "theorem")) => {
                REASON_DECISION
            }
            "gotcha" => "gotcha",
            "failure" => "failure",
            _ => continue,
        };
        let Some(id) = it["entry_id"].as_str().and_then(|s| s.parse::<Id>().ok()) else {
            continue;
        };
        let Some(space) = it["space"]["id"]
            .as_str()
            .and_then(|s| s.parse::<Id>().ok())
        else {
            continue;
        };
        let Some(target) = targets
            .iter()
            .position(|t| t.spaces.iter().any(|s| s.id == space))
        else {
            continue;
        };
        let title = hint_title(it["title"].as_str().unwrap_or_default());
        let reference = format!("i:{id}");
        let ik = it["insight_kind"].as_str().unwrap_or_default();
        let block = hint_line(
            "",
            &title,
            &[ik, certainty.as_deref().unwrap_or_default()],
            &reference,
        );
        let c = Cand {
            target,
            tref: TargetRef {
                kind: TargetKind::Entry,
                id,
            },
            rev: it["rev"].as_i64().unwrap_or(0),
            reference,
            kind: "insight",
            title,
            certainty,
            reason,
            block,
            age_days: item_age(it),
        };
        if reason == REASON_DECISION {
            decisions.push(c);
        } else {
            traps.push(c);
        }
    }
    Ok((decisions, traps))
}

/// Пути файлов, упомянутые в `task`: слова с `/`, `\` или `.`, без кавычек, скобок,
/// знаков препинания по краям и суффикса `:<строка>[:<столбец>]`, нормализованные
/// ([`zam_store::file_refs::normalize_ref_path`]); до [`BRIEF_PATHS_MAX`], без повторов.
fn task_paths(task: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let words = task.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | ','
                    | ';'
                    | '«'
                    | '»'
            )
    });
    for w in words {
        let mut w = w.trim_end_matches(['.', ':', '!', '?']);
        for _ in 0..2 {
            if let Some((a, b)) = w.rsplit_once(':')
                && !b.is_empty()
                && b.chars().all(|c| c.is_ascii_digit())
            {
                w = a;
            }
        }
        if !w.contains(['/', '\\', '.']) {
            continue;
        }
        let Ok(p) = zam_store::file_refs::normalize_ref_path(&w.replace('\\', "/")) else {
            continue;
        };
        if !out.contains(&p) {
            out.push(p);
        }
        if out.len() >= BRIEF_PATHS_MAX {
            break;
        }
    }
    out
}

/// Записи со ссылками на файлы из `task` (индекс `file_refs` решения запроса): путь совпадает
/// точно или оканчивается на `/<путь из task>`. Без решения или решение вне области
/// ([`scoped_solution`]) — пусто; сбой чтения — WARN.
async fn file_cands(
    req: &RecallReq,
    headers: &HeaderMap,
    task: &str,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Vec<Cand> {
    let mut out: Vec<Cand> = Vec::new();
    // совпадения по хвосту — после точных всех баз
    let mut tail_out: Vec<Cand> = Vec::new();
    // решение без доступа исключено, как в поиске
    let Some(guid) = scoped_solution(health.targets(), req, headers) else {
        return out;
    };
    let paths = task_paths(task);
    if paths.is_empty() {
        return out;
    }
    for (i, db, spaces) in live_targets(health, |_, t| entry_spaces(t)) {
        let Some(r) = deadline
            .step(zam_store::file_refs::refs_index(
                &db,
                guid.as_str(),
                &spaces,
            ))
            .await
        else {
            break;
        };
        let index = match r {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "recall: индекс ссылок на файлы не прочитан");
                continue;
            }
        };
        let (exact, tail) = matched_paths(&index, &paths);
        for (pr, is_exact) in exact
            .into_iter()
            .map(|p| (p, true))
            .chain(tail.into_iter().map(|p| (p, false)))
        {
            {
                for it in &pr.items {
                    let Some((letter, raw)) = it.id.split_once(':') else {
                        continue;
                    };
                    let Ok(id) = raw.parse::<Id>() else {
                        continue;
                    };
                    let (tkind, kind) = match letter {
                        "n" => (TargetKind::Node, "note"),
                        _ => (
                            TargetKind::Entry,
                            EntryKind::parse(&it.kind).map_or("entry", EntryKind::as_str),
                        ),
                    };
                    let stale = if it.state == zam_store::RefState::Stale {
                        "возможно устарело"
                    } else {
                        ""
                    };
                    let title = hint_title(&it.title);
                    let block = hint_line(
                        &format!("файл {}: ", pr.path),
                        &title,
                        &[kind, stale],
                        &it.id,
                    );
                    let c = Cand {
                        target: i,
                        tref: TargetRef { kind: tkind, id },
                        rev: 0,
                        reference: it.id.clone(),
                        kind,
                        title,
                        certainty: None,
                        reason: REASON_FILE,
                        block,
                        age_days: None,
                    };
                    if is_exact {
                        out.push(c);
                    } else {
                        tail_out.push(c);
                    }
                }
            }
        }
    }
    out.extend(tail_out);
    out
}

/// Пути индекса, упомянутые в `task`: `(точные совпадения, совпадения по хвосту /<путь>)` —
/// каждая группа в порядке путей `paths`, путь индекса — не больше одного раза.
fn matched_paths<'a>(
    index: &'a [zam_store::PathRefs],
    paths: &[String],
) -> (Vec<&'a zam_store::PathRefs>, Vec<&'a zam_store::PathRefs>) {
    let mut exact: Vec<&zam_store::PathRefs> = Vec::new();
    for want in paths {
        exact.extend(index.iter().filter(|pr| pr.path == *want));
    }
    let mut tail: Vec<&zam_store::PathRefs> = Vec::new();
    for want in paths {
        let suffix = format!("/{want}");
        for pr in index.iter().filter(|pr| pr.path.ends_with(&suffix)) {
            if !exact.iter().chain(&tail).any(|p| std::ptr::eq(*p, pr)) {
                tail.push(pr);
            }
        }
    }
    exact.dedup_by(|a, b| std::ptr::eq(*a, *b));
    (exact, tail)
}

/// Действующие решения (`decision`) пространства решения за [`RECOVERY_DECISIONS_DAYS`] дней,
/// новые первыми (пакет восстановления, §9.2). Без решения в области — пусто.
async fn decision_cands(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    sol: Option<(usize, Id)>,
) -> Result<Vec<Cand>, ApiError> {
    let since = zam_store::days_ago(
        zam_store::time::day_start_utc(zam_store::time::now()),
        RECOVERY_DECISIONS_DAYS,
    );
    let spaces: Vec<(usize, Id)> = sol.into_iter().collect();
    Ok(entries_of(health, deadline, &spaces, |s| EntryFilter {
        statuses: vec![EntryStatus::Active],
        data_kind: Some("decision".to_string()),
        since: Some(since),
        ..entry_filter(s, EntryKind::Insight)
    })
    .await?
    .iter()
    .map(|(i, e)| entry_cand(*i, e, REASON_DECISION, ""))
    .collect())
}

/// Строки дайджеста, что не подсказки записей (ни `session_seen`, ни `usage`): уведомления,
/// строка открытых вопросов, строка открытых задач, строки после правил (словарь, проверенные
/// команды, строка карты кода) и мини-карта кода `### Карта кода`.
#[derive(Default)]
struct Lines {
    notices: Vec<String>,
    /// Раздел действующего протокола `(заголовок, текст)` при устаревшем блоке (M8.7 §5.2): сразу
    /// за уведомлениями, резерв сверх бюджета, как Rules.
    protocol: Option<(String, String)>,
    /// Строки-действия о застое задач сессии (M8.7 §3.3): первыми в разделе `### Задачи`, со
    /// стойкостью обязательных строк.
    stale_lines: Vec<String>,
    open_line: Option<String>,
    /// Строка открытых задач ([`open_tasks_line`]): в разделе задач, до строки плана.
    open_tasks: Option<String>,
    /// Строка плана из идей ([`plan_line`]): за разделом задач.
    plan_line: Option<String>,
    /// Длина очереди разбора (строка [`IDEAS_REVIEW_HINT`]); 0 — очереди нет.
    ideas_queue: usize,
    /// Строки словаря и проверенных команд — с адресом снятой строки ([`Omit`]).
    after_rules: Vec<(String, Omit)>,
    /// Строка карты кода (M5.6 §10): в дайджесте и восстановлении — резерв вместе с Rules, под
    /// пределом канала не снимается (повторное ревью 8a, 2а).
    code_line: Option<String>,
    code_map: Vec<String>,
    /// Правила разделов правил (Rules и правила проекта — общее, ключ — узел): место в приоритете
    /// ([`rule_order`], при двух разделах — общее, [`joint_ranks`]) и строка L0 — для урезания
    /// под предел вывода канала ([`RulesFit`]).
    rules_short: HashMap<TargetRef, RuleShort>,
    /// Правил сверх `RULES_MAX` (строка [`rules_hidden_line`]).
    rules_hidden: usize,
    /// Текст хоть одного правила обрезан до [`RULE_L1_TOKENS`] (строка [`RULES_SHORT_NOTE`]).
    rules_cut: bool,
    /// Правил проекта сверх `rules_max` и предела токенов раздела (строка
    /// [`project_rules_hidden_line`]; M9.1, правила проекта §6.2).
    project_rules_hidden: usize,
    /// Текст хоть одного правила проекта обрезан (строка [`RULES_SHORT_NOTE`] в его разделе).
    project_rules_cut: bool,
    /// «Последнее известное состояние» — снимок сессии (M6 §8а, [`super::snapshot`]).
    snapshot: Option<super::snapshot::Shown>,
    /// «Прошлая работа» — передача дел (M8.5 §3 п. 1, [`handoff`]): сразу за задачами.
    handoff: Option<handoff::Handoff>,
    /// Корней решения сверх [`SOLUTION_ROOT_MAX`] (M7.5 §8.9 п. 1): строка
    /// [`solution_roots_more`] последней в разделе `### Решение`; 0 — строки нет.
    roots_more: usize,
    /// Строка внутренних работ (M7.3 §6.3 п. 5, [`works_line`]): после строки идей, первой из
    /// служебных строк волны M7.3.
    works_line: Option<String>,
    /// Строка регрессии ночной проверки памяти (M7.3 §6.5 п. 7): первый `session_start` сессии,
    /// последняя из служебных строк волны (идеи → работы → регрессия).
    check_line: Option<String>,
}

/// Правило раздела для урезания под предел вывода: место в приоритете ([`rule_order`]),
/// строка L0 ([`rule_l0_block`]) и обрезан ли его текст в разделе (с «…»).
struct RuleShort {
    rank: usize,
    l0: String,
    /// Строка пути без фразы `<путь> … n:<id>` (шаг (1″) [`pack_limited`]).
    bare: String,
    cut: bool,
    /// Токены L1 текста правила (не больше [`RULE_L1_TOKENS`]) — мера предела раздела Rules,
    /// та же, что у суммы `l1_tokens` статуса и порога `rules.warn_tokens` (аудит 2, B10).
    l1_tokens: usize,
}

/// Текст правила для раздела Rules — тело заметки без frontmatter.
fn rule_body(text: &str) -> &str {
    text.get(zam_markdown::parse(text).body_start..)
        .unwrap_or(text)
}

/// L1 правила (M6 §8, решение контролёра по ревью 8a): текст правила с маскированными секретами
/// до `budget_cap(RULE_L1_TOKENS)` (M6 §4.2: без модели — с запасом оценки); `true` — обрезан с
/// «…». Обвязка без потери смысла (задача 8c): строки абзаца — одной строкой ([`unwrap_lines`]),
/// первый заголовок `# `, слова которого все есть в пути правила, опущен ([`heading_repeats`]).
/// Тот же текст считает `GET /index/status` (`rules.l1_tokens`, `rules_heavy`).
pub(crate) fn rule_l1(text: &str, path: &str) -> (String, bool) {
    let body = zam_markdown::mask_text(rule_body(text));
    let body = unwrap_lines(body.trim());
    // правило из одного заголовка-повтора остаётся с заголовком: пустого текста не бывает
    let body = match body.split_once('\n') {
        Some((first, rest)) if heading_repeats(first, path) && !rest.trim().is_empty() => {
            rest.trim_start().to_string()
        }
        _ => body,
    };
    truncate_marked(
        body.trim(),
        zam_store::budget_cap(RULE_L1_TOKENS),
        &count_tokens,
    )
}

/// Строка правила раздела Rules: `<путь> [надёжность] n:<id>` — без метки подсказки и слова
/// «правило» (под заголовком `### Правила` они лишние; так же у строки L0, [`rule_l0_block`]).
fn rule_head(path: &str, certainty: Option<&str>, reference: &str) -> String {
    hint_line("", path, &[certainty.unwrap_or_default()], reference)
        .trim_start_matches(HINT_PREFIX)
        .trim_start()
        .to_string()
}

/// Заголовок `# …` повторяет путь правила: все его слова (буквы и цифры, без регистра) есть среди
/// слов пути (`process/code-review` — `code`, `review`). Такой заголовок — обвязка: путь в строке
/// правила уже называет его.
fn heading_repeats(line: &str, path: &str) -> bool {
    let Some(h) = line.strip_prefix("# ") else {
        return false;
    };
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let p = words(path);
    let hw = words(h);
    !hw.is_empty() && hw.iter().all(|w| p.contains(w))
}

/// Абзацы Markdown — одной строкой (задача 8c): мягкий перенос внутри абзаца — пробел (так его и
/// читает Markdown), пустые строки между блоками опускаются. Не склеиваются: заголовки, элементы
/// списков, цитаты, таблицы, строки с отступом от 4 пробелов, строки с жёстким переносом (два
/// пробела или `\` в конце), подчёркивания setext (`===`, `---`) и разделители (`---`, `***`,
/// `___`) и всё внутри блока кода ```/~~~ — они остаются отдельными строками как есть.
///
/// Известные ограничения (разбор построчный, без полного парсера CommonMark): строка таблицы без
/// ведущего `|` склеивается с соседней; табуляция в отступе считается одним символом (строка с
/// отступом в один таб склеивается); ограждение кода из 4 бэктиков закрывается первой строкой с
/// 3 бэктиками внутри него; ленивое продолжение цитаты (`>` только в первой строке) склеивается
/// с ней. Все случаи сохраняют текст, меняется только перенос строки.
fn unwrap_lines(text: &str) -> String {
    // подчёркивание setext или разделитель: строка из одного символа `=`, `-`, `*`, `_`
    // (пробелы между ними допустимы), `=` — от одного, прочие — от трёх
    let rule_line = |t: &str| {
        let c: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
        match c.first() {
            Some('=') => c.iter().all(|&x| x == '='),
            Some(&f @ ('-' | '*' | '_')) => c.len() >= 3 && c.iter().all(|&x| x == f),
            _ => false,
        }
    };
    let starts_block = |l: &str| {
        let t = l.trim_start();
        let lead = l.len() - t.len();
        lead >= 4
            || rule_line(t)
            || t.starts_with('#')
            || t.starts_with('>')
            || t.starts_with('|')
            || t.starts_with("```")
            || t.starts_with("~~~")
            || ["- ", "* ", "+ "].iter().any(|m| t.starts_with(m))
            || {
                let d = t.bytes().take_while(u8::is_ascii_digit).count();
                d > 0 && matches!(t.as_bytes().get(d..d + 2), Some([b'.' | b')', b' ']))
            }
    };
    let mut out: Vec<String> = Vec::new();
    // последняя строка открыта для продолжения абзаца
    let mut open = false;
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let t = line.trim_start();
        if let Some(f) = fence {
            out.push(line.trim_end().to_string());
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if t.is_empty() {
            open = false;
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(&t[..3]);
            out.push(line.trim_end().to_string());
            open = false;
            continue;
        }
        let hard = line.ends_with("  ") || line.ends_with('\\');
        if open && !starts_block(line) {
            let last = out.last_mut().expect("открытая строка есть");
            last.push(' ');
            last.push_str(line.trim());
        } else {
            out.push(line.trim_end().to_string());
        }
        // заголовок, строка таблицы и подчёркивание/разделитель абзац не продолжают; элемент
        // списка — продолжает (ленивое продолжение Markdown)
        open = !hard && !t.starts_with('#') && !t.starts_with('|') && !rule_line(t);
    }
    out.join("\n")
}

/// Приоритет правил (ревью 8a, I1; M6 §8): надёжность (`axiom` → `theorem` → прочие), затем
/// давность создания (старые — основа проекта, новые чаще уточняют), затем путь. Детерминирован
/// при неизменной базе и не зависит от имён: `security/*` и `process/*` не уходят первыми из-за
/// алфавита. Отбор `RULES_MAX` и урезание под предел вывода идут с конца этого порядка.
fn rule_order(a: &zam_store::Node, b: &zam_store::Node) -> std::cmp::Ordering {
    let rank = |n: &zam_store::Node| match n.certainty {
        Some(Certainty::Axiom) => 0,
        Some(Certainty::Theorem) => 1,
        _ => 2,
    };
    (rank(a), a.created_at, &a.path).cmp(&(rank(b), b.created_at, &b.path))
}

/// Строка L0 правила под пределом канала: `<путь> — <первая фраза L0> [<cert>] n:<id>` (под
/// заголовком `### Правила` метка `ZeroAIMemory:` и слово «правило» лишние — экономия канала);
/// фраза — до [`RULE_L0_TOKENS`], длиннее — с «…». `path` — путь правила в строке (у правила
/// проекта — без `rules/`, M9.1, правила проекта §6.2).
fn rule_l0_block(n: &zam_store::Node, path: &str) -> String {
    let mut title = path.to_string();
    if let Some(l0) = n.l0.as_deref().map(one_line).filter(|s| !s.is_empty()) {
        let l0 = zam_markdown::mask_text(&l0);
        let l0 = rule_l0_phrase(&l0, zam_store::budget_cap(RULE_L0_TOKENS));
        if !l0.is_empty() {
            title.push_str(" — ");
            title.push_str(&l0);
        }
    }
    let certainty = certainty_str(n.certainty);
    hint_line(
        "",
        &title,
        &[certainty.as_deref().unwrap_or_default()],
        &format!("n:{}", n.id),
    )
    // под заголовком `### Правила` метка подсказки лишняя — ≈ 14 байт строки у Codex
    .trim_start_matches(HINT_PREFIX)
    .trim_start()
    .to_string()
}

/// Строка правила без фразы — `<путь> … [<cert>] n:<id>` (шаг (1″) [`pack_limited`]: место под
/// обязательные строки; «…» — текст правила опущен, полностью — `memory_read n:<id>`). `path` —
/// путь правила в строке, как у [`rule_l0_block`].
fn rule_bare_block(n: &zam_store::Node, path: &str) -> String {
    let certainty = certainty_str(n.certainty);
    hint_line(
        "",
        &format!("{path} …"),
        &[certainty.as_deref().unwrap_or_default()],
        &format!("n:{}", n.id),
    )
    .trim_start_matches(HINT_PREFIX)
    .trim_start()
    .to_string()
}

/// Фраза L0 правила: первая фраза до `cap` токенов (длиннее — обрезка с «…»); если за ней в
/// L0 есть ещё текст — точка в конце заменяется на «…» (повторное ревью 8a, I-b: вторая фраза
/// часто несёт исключение или запрет, её потеря не молчит).
fn rule_l0_phrase(l0: &str, cap: usize) -> String {
    let l0 = l0.trim();
    let first = first_sentence(l0);
    let (mut out, cut) = truncate_marked(first, cap, &count_tokens);
    if !cut && first.len() < l0.len() {
        // точка или «…» в конце первой фразы — одна пометка «…», не «……»
        let base = out.trim_end_matches(['.', '…']).to_string();
        let marked = format!("{base}…");
        out = if count_tokens(&marked) <= cap {
            marked
        } else {
            truncate_marked(&base, cap.saturating_sub(1), &count_tokens).0
        };
        if !out.ends_with('…') {
            out.push('…');
        }
    }
    out
}

/// Первая фраза текста: до `.`, `!`, `?` или `…` с пробелом или концом после; нет — весь текст.
/// Известное ограничение: точка сокращения с пробелом («т. е.», «e.g. ») считается концом фразы.
fn first_sentence(s: &str) -> &str {
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '.' | '!' | '?' | '…') && it.peek().is_none_or(|(_, n)| n.is_whitespace())
        {
            return &s[..i + c.len_utf8()];
        }
    }
    s
}

/// Строка-пояснение раздела Rules, если хоть одно правило показано строкой L0 (повторное ревью
/// 8a): в стиле прочих пометок подсказок.
const RULES_SHORT_NOTE: &str =
    "ZeroAIMemory: правила сокращены («…» — обрезано) — полностью memory_read n:<id>";

/// Событие `session_tokens` резерва Rules дайджеста и пакета восстановления (M6 §8).
pub const RULES_TOKEN_EVENT: &str = "rules";

/// Событие `session_tokens` резерва `### Правила проекта` дайджеста и пакета восстановления
/// (M9.1, правила проекта §6.4, решение автора §16 п. 4): подпись события — одна на сервер,
/// страницу «Сессии» и `zam sessions tokens`.
pub const PROJECT_RULES_TOKEN_EVENT: &str = "project_rules";

/// Строка о правилах, что не показаны (сверх `RULES_MAX` или не вошли в предел вывода).
fn rules_hidden_line(n: usize) -> String {
    format!("ZeroAIMemory: не показано — правил: {n} (memory_tree Rules)")
}

/// Строка о правилах проекта, что не показаны (сверх `rules_max`, предела токенов раздела или
/// предела вывода; M9.1, правила проекта §6.2).
fn project_rules_hidden_line(n: usize) -> String {
    format!("ZeroAIMemory: не показано — правил проекта: {n} (memory_tree solution:/rules)")
}

/// Заголовок раздела правил проекта со строкой [`PROJECT_RULES_NOTE`] — выводится вместе с ним
/// (§6.1).
fn project_rules_head() -> String {
    format!("{SECTION_PROJECT_RULES}\n{PROJECT_RULES_NOTE}")
}

/// Заголовок раздела корней решения дайджеста и пакета восстановления.
const SECTION_SOLUTION: &str = "### Решение";

/// Строка раздела `SECTION_SOLUTION` о `n` корнях сверх [`SOLUTION_ROOT_MAX`] (M7.5 §8.9 п. 1):
/// последний блок раздела, в его бюджете; дайджест пишет её по-русски, как прочие служебные строки
/// (`en` — для текстов на английском, тот же смысл).
pub fn solution_roots_more(n: usize, lang: crate::agent_setup::Lang) -> String {
    match lang {
        crate::agent_setup::Lang::Ru => format!(
            "ZeroAIMemory: ещё {n} {} — memory_tree",
            zam_core::text::plural_ru(n as u64, "корень", "корня", "корней")
        ),
        crate::agent_setup::Lang::En => format!(
            "ZeroAIMemory: {n} more root{} — memory_tree",
            if n == 1 { "" } else { "s" }
        ),
    }
}

/// Дайджест `session_start`: строки [`Lines`] и разделы-кандидаты.
type Digest = (Lines, Vec<(Option<&'static str>, Vec<Cand>)>);

/// Заголовок мини-карты кода дайджеста (M6 §8).
const SECTION_CODE_MAP: &str = super::code::DIGEST_MAP_TITLE;

/// Мини-карта кода дайджеста: центральные символы карты решения строками `<путь>:<line> <kind>
/// <qual>` в пределах `recall.digest_code_map_tokens` (с заголовком, `budget_cap`); 0 — пусто.
async fn code_digest_map(
    st: &AppState,
    req: &RecallReq,
    headers: &HeaderMap,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Vec<String> {
    let budget = st.cfg.recall.digest_code_map_tokens;
    if budget == 0 {
        return Vec::new();
    }
    let Some((i, guid)) = code_target(health.targets(), req, headers) else {
        return Vec::new();
    };
    if !health.alive[i] {
        return Vec::new();
    }
    let db = health.targets()[i].db.clone();
    let Some(lines) = deadline
        .step(super::code::digest_map_lines(&db, guid.as_str(), budget))
        .await
    else {
        return Vec::new();
    };
    lines
}

/// Цель с картой кода решения запроса: `(индекс цели, GUID)` — решение в области
/// ([`scoped_solution`]); карта хранится в базе владельца решения (у участника — чужая цель).
fn code_target(
    targets: &[SearchTarget],
    req: &RecallReq,
    headers: &HeaderMap,
) -> Option<(usize, SolutionGuid)> {
    let guid = scoped_solution(targets, req, headers)?;
    let i = targets.iter().position(|t| match &t.solution {
        Some(info) => info.guid == guid,
        None => t.spaces.iter().any(|s| {
            s.kind == SpaceKind::Solution && s.solution_guid.as_deref() == Some(guid.as_str())
        }),
    })?;
    Some((i, guid))
}

/// Строка карты кода дайджеста (M5.6 §10, [`super::code::code_line`]); нет решения, карты или
/// срок вышел — `None`.
async fn code_digest_line(
    req: &RecallReq,
    headers: &HeaderMap,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Option<String> {
    let (i, guid) = code_target(health.targets(), req, headers)?;
    if !health.alive[i] {
        return None;
    }
    let db = health.targets()[i].db.clone();
    deadline
        .step(super::code::code_line(&db, guid.as_str()))
        .await
        .flatten()
}

/// Имена символов из `task` для раздела `### Код`: слова вида `Тип::метод` или `a.b` (кандидаты
/// `qual`, первыми), затем идентификаторы [`zam_code::focus_idents`]; без повторов.
fn task_idents(task: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in task.split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | ',' | ';')) {
        let w = w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
        if w.contains("::") && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    for w in zam_code::focus_idents(task) {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// Строки раздела `### Код` пакета под задачу (M5.6 §10): символы карты решения с именами или
/// `qual` из `task` (точные `qual` первыми), затем символы путей из `task`
/// (`code_symbols_named`), до [`BRIEF_CODE_MAX`]; строка — `<путь>:<line> <kind> <sig или
/// qual>`; вместе с заголовком — не больше `code.brief_tokens` (остаток общего бюджета
/// соблюдает упаковка). Строка — с путём её файла (вход триггеров `file_glob` пакета, M7.5 §8.9
/// п. 2). Нет решения, карты или срок вышел — пусто; сбой чтения — WARN.
async fn code_brief_lines(
    st: &AppState,
    req: &RecallReq,
    headers: &HeaderMap,
    task: &str,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Vec<(String, String)> {
    let budget = st.cfg.code.brief_tokens;
    let Some((i, guid)) = code_target(health.targets(), req, headers) else {
        return Vec::new();
    };
    if budget == 0 || !health.alive[i] {
        return Vec::new();
    }
    let (names, paths) = (task_idents(task), task_paths(task));
    if names.is_empty() && paths.is_empty() {
        return Vec::new();
    }
    let db = health.targets()[i].db.clone();
    let Some(r) = deadline
        .step(zam_store::code::code_symbols_named(
            &db,
            guid.as_str(),
            &names,
            &paths,
            BRIEF_CODE_MAX,
        ))
        .await
    else {
        return Vec::new();
    };
    let hits = match r {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "recall: символы карты кода не прочитаны");
            return Vec::new();
        }
    };
    let mut used = count_tokens(&format!("\n{SECTION_CODE}\n"));
    // сумма строк — против `budget_cap` (M6 §4.2: без модели — с запасом оценки)
    let budget = zam_store::budget_cap(budget);
    let mut out = Vec::new();
    for h in hits {
        let what = h
            .sig
            .as_deref()
            .map(one_line)
            .unwrap_or_else(|| h.qual.clone());
        let line = format!("{}:{} {} {what}", h.path, h.line, h.kind.as_str());
        let cost = count_tokens(&format!("{line}\n"));
        if used + cost <= budget {
            used += cost;
            out.push((line, h.path.clone()));
        }
    }
    out
}

/// Проверенных команд в строке дайджеста (M4.5 §7).
pub const VERIFIED_COMMANDS_MAX: usize = 3;

/// Строка `Проверенные команды: <path> (проверено <verified_at>)[; …]` — до
/// [`VERIFIED_COMMANDS_MAX`] заметок пространства решения с `verified_at`, новые проверки первыми
/// (решение владельца 2026-10-28: проверенные команды — заметки с `verified_at`); `None` — таких
/// нет, решения нет или срок вышел. Сбой чтения базы чужого решения исключает его (как всюду).
async fn verified_line(
    health: &mut Health<'_>,
    deadline: &mut Deadline,
    sol: Option<(usize, Id)>,
) -> Option<String> {
    let (i, space) = sol?;
    if !health.alive[i] {
        return None;
    }
    let db = health.targets()[i].db.clone();
    let r = deadline
        .step(zam_store::verified_notes(&db, space, VERIFIED_COMMANDS_MAX))
        .await?;
    let notes = match health.soft(i, r) {
        Ok(Some(n)) => n,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(error = %e, "recall: проверенные команды не прочитаны");
            return None;
        }
    };
    let parts: Vec<String> = notes
        .iter()
        .map(|n| {
            format!(
                "{} (проверено {})",
                one_line(&n.path),
                one_line(n.verified_at.trim())
            )
        })
        .collect();
    (!parts.is_empty()).then(|| format!("Проверенные команды: {}", parts.join("; ")))
}

/// Строка `Словарь: N терминов — memory_search kinds=[term]` (N — действующие термины решения
/// и Knowledge области; «1 термин», «74 термина» — [`zam_core::text::plural_ru`], M6.6 §4.3);
/// `None` — терминов нет или срок вышел.
async fn glossary_line(
    st: &AppState,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Option<String> {
    let mut n = 0;
    for (_, db, spaces) in live_targets(health, |_, t| entry_spaces(t)) {
        match deadline.step(st.glossary.index(&db)).await? {
            Ok(idx) => n += idx.count_in(&spaces),
            Err(e) => tracing::warn!(error = %e, "recall: словарь не прочитан"),
        }
    }
    (n > 0).then(|| {
        let word = zam_core::text::plural_ru(n as u64, "термин", "термина", "терминов");
        format!("Словарь: {n} {word} — memory_search kinds=[term]")
    })
}

/// Строки словаря к тексту (`prompt` — первые 512 символов, `task` пакета — 2000): термины
/// решения и Knowledge, чьё имя или псевдоним встречается в первых `chars` символах `prompt`
/// (см. модуль). Сбой чтения словаря — без подсказок.
async fn term_cands(
    st: &AppState,
    prompt: &str,
    chars: usize,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Vec<Cand> {
    let mut out: Vec<Cand> = Vec::new();
    if prompt.trim().is_empty() {
        return out;
    }
    for (i, db, spaces) in live_targets(health, |_, t| entry_spaces(t)) {
        let Some(r) = deadline.step(st.glossary.index(&db)).await else {
            break;
        };
        let idx = match r {
            Ok(idx) => idx,
            Err(e) => {
                tracing::warn!(error = %e, "recall: словарь не прочитан, без подсказок терминов");
                continue;
            }
        };
        let inflect = chars == crate::glossary::HINT_TEXT_CHARS && st.cfg.recall.dialogue_retrieval;
        for t in idx.find_for_prompt(prompt, &spaces, chars, inflect) {
            if out.iter().any(|c| c.tref.id == t.id) {
                continue;
            }
            let reference = format!("t:{}", t.id);
            let def = zam_markdown::mask_text(&one_line(&t.definition));
            let title = hint_title(&t.title);
            let block = hint_line("термин ", &format!("«{title}» — {def}"), &[], &reference);
            out.push(Cand {
                target: i,
                tref: TargetRef {
                    kind: TargetKind::Entry,
                    id: t.id,
                },
                rev: t.rev,
                reference,
                kind: "term",
                title,
                certainty: None,
                reason: REASON_GLOSSARY,
                block,
                age_days: None,
            });
        }
    }
    out
}

/// Порог балла подсказки к `prompt` по ответу внутреннего поиска `search`: поиск деградировал до
/// FTS (`degraded`) — `recall.prompt_min_score_fts` (не задан — `prompt_min_score`), иначе
/// `recall.prompt_min_score` (M6 §9).
fn prompt_min_score(st: &AppState, search: &Value) -> f64 {
    if search_degraded(search) {
        st.cfg
            .recall
            .prompt_min_score_fts
            .unwrap_or(st.cfg.recall.prompt_min_score)
    } else {
        st.cfg.recall.prompt_min_score
    }
}

/// Поиск подсказок деградировал до FTS: поле `degraded` ответа внутреннего `/search` (нет модели,
/// ORT или Qdrant) — у порога [`prompt_min_score`] и правила покрытия `prompt` без модели
/// (`recall.prompt_fts_coverage`, M7.5 §8.3 п. 1).
fn search_degraded(search: &Value) -> bool {
    search["degraded"].as_bool() == Some(true)
}

/// Внутренний `POST /search` подсказок (тело `body`): без сессии (показанное учитывает сам
/// `/recall`), `area` — в `X-Zam-Area`, если его нет. Срок вышел — `None`; сбой поиска —
/// `None` и `warnings: ["recall search failed"]`; предупреждения поиска переходят в ответ.
/// `path` задаёт отбор для реплики и облегчённый поиск для идей,
/// `SearchPath::Standard` — обычный поиск.
///
/// `idea_light_search`: ideas::idea_light_search
#[allow(clippy::too_many_arguments)]
async fn inner_search(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    area: Option<&str>,
    body: Value,
    path: SearchPath,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<Option<Value>, ApiError> {
    let mut h = headers.clone();
    h.remove(SESSION_HEADER);
    if let Some(a) = zam_store::normalize_area(area)
        && !h.contains_key(AREA_HEADER)
    {
        h.insert(
            AREA_HEADER,
            HeaderValue::from_str(&a)
                .map_err(|_| ApiError::BadRequest("area: печатные символы".into()))?,
        );
    }
    // без сессии и с `no_cache` внутренний поиск ничего не учитывает (показанное учитывает сам
    // `/recall`) — и у ночной проверки, которая зовёт `/recall` без учёта
    let search = super::search::search_with(
        State(st.clone()),
        p.clone(),
        h,
        None,
        Ok(Bytes::from(body.to_string())),
        path,
        Accounting::Normal,
        // векторы — не дольше остатка срока сбора за вычетом запаса на FTS и сборку ответа
        Some(deadline.at),
    );
    let Some(r) = deadline.step(search).await else {
        return Ok(None);
    };
    // сбой поиска подсказки не валит: тишина и предупреждение
    let failed = |health: &mut Health<'_>, what: &dyn std::fmt::Display| {
        tracing::warn!(error = %what, "recall: поиск подсказок не удался");
        health.warnings.push(WARN_PROMPT_SEARCH_FAILED.into());
        Ok(None)
    };
    let resp = match r {
        Ok(resp) => resp,
        Err(e) => return failed(health, &e),
    };
    let status = resp.status();
    if status != StatusCode::OK {
        return failed(health, &status);
    }
    let bytes = match axum::body::to_bytes(resp.into_body(), usize::MAX).await {
        Ok(b) => b,
        Err(e) => return failed(health, &e),
    };
    let v: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return failed(health, &e),
    };
    if let Some(ws) = v["warnings"].as_array() {
        health
            .warnings
            .extend(ws.iter().filter_map(Value::as_str).map(str::to_string));
    }
    Ok(Some(v))
}

/// `post_tool`: `error_regex`, затем FTS по insight (см. модуль); `diag_words` —
/// `recall.post_tool_diag_words` (M7.5 §8.3 п. 4).
async fn error_hints(
    req: &RecallReq,
    rule: &CoverageRule,
    diag_words: bool,
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<Vec<Cand>, ApiError> {
    let raw = req.error.as_deref().unwrap_or_default();
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut cut = raw.len().min(ERROR_SCAN_MAX);
    while !raw.is_char_boundary(cut) {
        cut -= 1;
    }
    let scan = &raw[..cut];
    let targets = health.targets();
    let lead = "эта ошибка уже разбиралась: ";
    let mut out: Vec<Cand> = Vec::new();
    let mut taken: HashSet<TargetRef> = HashSet::new();

    // 1. error_regex действующих триггеров
    for (i, t) in targets.iter().enumerate() {
        let spaces = entry_spaces(t);
        if spaces.is_empty() || !health.alive[i] {
            continue;
        }
        let Some(r) = deadline.step(active_triggers(&t.db, &spaces)).await else {
            break;
        };
        let Some(rows) = health.soft(i, r)? else {
            continue;
        };
        for row in rows {
            if row.kind != TriggerKind::ErrorRegex
                || out.len() >= POST_TOOL_MAX
                || taken.contains(&TargetRef {
                    kind: TargetKind::Entry,
                    id: row.entry_id,
                })
            {
                continue;
            }
            if let (Some(tools), Some(tool)) = (&row.tools, req.tool.as_deref())
                && !tools.iter().any(|x| x == tool)
            {
                continue;
            }
            if !error_regex_matches(&row.pattern, scan) {
                continue;
            }
            // поля подсказки — из строки триггера (живой insight `active`/`revisit`); ревизия
            // отметке `recall` не нужна (повторы считаются без ревизии) — 0
            let tref = TargetRef {
                kind: TargetKind::Entry,
                id: row.entry_id,
            };
            taken.insert(tref);
            let reference = format!("i:{}", row.entry_id);
            let certainty = certainty_str(row.certainty);
            let title = hint_title(&row.title);
            let block = hint_line(
                lead,
                &title,
                &[
                    row.insight_kind.as_str(),
                    certainty.as_deref().unwrap_or_default(),
                ],
                &reference,
            );
            out.push(Cand {
                target: i,
                tref,
                rev: 0,
                reference,
                kind: "insight",
                title,
                certainty,
                reason: "error_regex",
                block,
                age_days: None,
            });
        }
    }

    // 2. FTS по insight по нормализованной ошибке; строка `Exit code <N>` агента — служебная
    // (M7.1 §4.6 п. 3)
    let body = strip_exit_header(raw);
    let normalized = normalize_error(body);
    let terms = error_terms(&normalized);
    if out.len() < POST_TOOL_MAX && !terms.is_empty() {
        let mut hits: Vec<(f64, usize, zam_store::FtsHit, bool)> = Vec::new();
        for (i, t) in targets.iter().enumerate() {
            let spaces = entry_spaces(t);
            if spaces.is_empty() || !health.alive[i] {
                continue;
            }
            let q = error_fts_query(normalized.clone(), spaces);
            let Some(r) = deadline.step(search_fts_channels(&t.db, q)).await else {
                break;
            };
            if let Some(ch) = health.soft(i, r)? {
                hits.extend(ch.bm25.into_iter().map(|h| (h.raw_score, i, h, ch.relaxed)));
            }
        }
        // bm25: меньше — лучше (слияние баз — по сырому баллу, как в поиске)
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        // M7.5 §8.3 п. 4: записи с кодом ошибки целиком — к строгой выдаче (после неё, до
        // ослабленной: строгие хиты не уступают место), без порога покрытия
        if diag_words {
            let codes: Vec<String> = terms.iter().filter(|t| is_error_code(t)).cloned().collect();
            if !codes.is_empty() {
                let found = code_hits(&codes, targets, health, deadline).await?;
                let (strict, relaxed): (Vec<_>, Vec<_>) = hits.into_iter().partition(|h| !h.3);
                hits = strict;
                hits.extend(found.into_iter().map(|(raw, i, h)| (raw, i, h, false)));
                hits.extend(relaxed);
            }
        }
        // порог покрытия ослабленного FTS — `recall.post_tool_coverage` (M6 §9) по предметным
        // словам ошибки (M7.1 §4.6 п. 3), при `post_tool_diag_words` — строк-диагностик, если они
        // есть (M7.5 §8.3 п. 4); нужен, только если ослабленный запрос что-то нашёл
        let cover = if hits.iter().any(|h| h.3) {
            // строки — в первых `ERROR_SCAN_MAX` байтах, как у `error_regex`
            let diag = diag_words
                .then(|| diagnostic_lines(strip_exit_header(scan)))
                .flatten()
                .map(|d| normalize_error(&d));
            let subject = diag.as_deref().unwrap_or(&normalized);
            Some(subject_cover(req, rule, subject, targets, health, deadline).await)
        } else {
            None
        };
        for (_, i, h, relaxed) in hits {
            if out.len() >= POST_TOOL_MAX {
                break;
            }
            let Some(e) = &h.entry else {
                continue;
            };
            if taken.contains(&h.target) {
                continue;
            }
            if relaxed
                && !cover
                    .as_ref()
                    .is_some_and(|c| c.enough(&format!("{}\n{}", e.title, h.text)))
            {
                continue;
            }
            taken.insert(h.target);
            let reference = format!("i:{}", h.target.id);
            let kind = e.insight_kind.clone().unwrap_or_default();
            let title = hint_title(&e.title);
            let block = hint_line(
                lead,
                &title,
                &[kind.as_str(), e.certainty.as_deref().unwrap_or_default()],
                &reference,
            );
            out.push(Cand {
                target: i,
                tref: h.target,
                rev: h.rev,
                reference,
                kind: "insight",
                title,
                certainty: e.certainty.clone(),
                reason: "error_fts",
                block,
                age_days: age_of(h.updated_at, h.verified_at.as_deref()),
            });
        }
    }
    Ok(out)
}

/// Запрос FTS подсказки `post_tool` по insight `active | revisit` пространств `spaces`: текст
/// `text` — нормализованная ошибка или её коды.
fn error_fts_query(text: String, spaces: Vec<Id>) -> FtsQuery {
    FtsQuery {
        drop_stop_words: false,
        alias_groups: Vec::new(),
        text,
        space_ids: spaces,
        path_prefix: None,
        top_k: 100,
        targets: TargetFilter {
            kinds: vec!["insight".into()],
            statuses: vec!["active".into(), "revisit".into()],
            area: None,
            certainty: Vec::new(),
            decided_by: None,
            file: None,
            insight_kinds: Vec::new(),
            entry_ids: Vec::new(),
        },
    }
}

/// Записи с кодом ошибки целиком (M7.5 §8.3 п. 4, `recall.post_tool_diag_words`): FTS по insight
/// по кодам `codes` ошибки (строгий — все коды, при пустом — любой), из находок — только те, у
/// которых в заголовке или тексте есть код запроса **целым словом** (префиксный терм FTS
/// `"e0425"*` нашёл бы и `E04251`); `(сырой балл bm25, цель, хит)` по баллу. Срок сбора вышел —
/// собранное.
async fn code_hits(
    codes: &[String],
    targets: &[SearchTarget],
    health: &mut Health<'_>,
    deadline: &mut Deadline,
) -> Result<Vec<(f64, usize, zam_store::FtsHit)>, ApiError> {
    let whole = |text: &str| {
        let text = text.to_lowercase();
        text.split(|c: char| !c.is_alphanumeric())
            .any(|w| codes.iter().any(|c| c == w))
    };
    let mut out = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        let spaces = entry_spaces(t);
        if spaces.is_empty() || !health.alive[i] {
            continue;
        }
        let q = error_fts_query(codes.join(" "), spaces);
        let Some(r) = deadline.step(search_fts_channels(&t.db, q)).await else {
            break;
        };
        if let Some(ch) = health.soft(i, r)? {
            out.extend(
                ch.bm25
                    .into_iter()
                    .filter(|h| {
                        h.entry
                            .as_ref()
                            .is_some_and(|e| whole(&format!("{}\n{}", e.title, h.text)))
                    })
                    .map(|h| (h.raw_score, i, h)),
            );
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(out)
}

/// Покрытие `post_tool` по предметным словам ошибки (M7.1 §4.6 п. 3,
/// [`CoverageQuery::subject`]): слова `normalized` без служебных фраз
/// ([`subject_error_terms`]), без имён каталогов из команды (`path_words` запроса) и без частых
/// слов — [`common_terms`]; коды ошибок не снимаются.
async fn subject_cover(
    req: &RecallReq,
    rule: &CoverageRule,
    normalized: &str,
    targets: &[SearchTarget],
    health: &Health<'_>,
    deadline: &mut Deadline,
) -> CoverageQuery {
    let terms = subject_error_terms(normalized);
    let path: HashSet<String> = req
        .path_words
        .iter()
        .flatten()
        .take(PATH_WORDS_MAX)
        .map(|w| w.to_lowercase())
        .collect();
    let counted: Vec<String> = terms
        .iter()
        .filter(|t| !is_error_code(t) && !path.contains(*t))
        .cloned()
        .collect();
    let common = common_terms(rule, counted, targets, health, deadline).await;
    CoverageQuery::subject(&terms, rule, |t| path.contains(t) || common.contains(t))
}

/// Частые слова `counted` (M7.1 §4.6 п. 3): [`is_common`] по документной частоте среди
/// действующих insight области поиска (пространства решения и Knowledge живых целей,
/// [`insight_term_docs`]) — у покрытия `post_tool` и подсказок `prompt` без модели (M7.5 §8.3
/// п. 1). `rule.common_pct = 100` — частота не считается. Сбой чтения частоты (WARN в журнал) или
/// срок сбора — без частых слов, как при `common_pct = 100`: подсказка не теряется из-за
/// вспомогательного запроса.
async fn common_terms(
    rule: &CoverageRule,
    counted: Vec<String>,
    targets: &[SearchTarget],
    health: &Health<'_>,
    deadline: &mut Deadline,
) -> HashSet<String> {
    let mut common: HashSet<String> = HashSet::new();
    if rule.common_pct < 100 && !counted.is_empty() {
        let (mut docs, mut df) = (0usize, vec![0usize; counted.len()]);
        let mut complete = true;
        for (i, t) in targets.iter().enumerate() {
            let spaces = entry_spaces(t);
            if spaces.is_empty() || !health.alive[i] {
                continue;
            }
            let statuses = vec!["active".to_string(), "revisit".to_string()];
            let step = insight_term_docs(&t.db, spaces, statuses, counted.clone());
            match deadline.step(step).await {
                Some(Ok(td)) => {
                    docs += td.docs;
                    df.iter_mut().zip(td.df).for_each(|(a, b)| *a += b);
                }
                Some(Err(e)) => {
                    tracing::warn!(
                        error = %e,
                        "recall: частота слов покрытия не прочитана — покрытие без частых слов"
                    );
                    complete = false;
                    break;
                }
                None => {
                    tracing::warn!(
                        reason = "recall timeout",
                        "recall: частота слов покрытия не посчитана до срока сбора — покрытие без \
                         частых слов"
                    );
                    complete = false;
                    break;
                }
            }
        }
        if complete {
            common = counted
                .iter()
                .zip(df)
                .filter(|(_, n)| is_common(*n, docs, rule.common_pct))
                .map(|(t, _)| t.clone())
                .collect();
        }
    }
    common
}

/// Ключ показа подсказки в `session_seen`.
fn seen_key(targets: &[SearchTarget], c: &Cand) -> SeenKey {
    SeenKey {
        owner_id: targets[c.target].owner,
        target: c.tref.into(),
        part: RECALL_PART.to_string(),
    }
}

/// Уже показанные этой сессии подсказки (любая ревизия): в текущей эпохе, а идеи — в любой
/// (M6 §7.2: одна идея — один показ за сессию). Сбой чтения — WARN, без фильтра.
async fn shown(
    s: Option<&RequestSession>,
    targets: &[SearchTarget],
    cands: &[&Cand],
) -> HashSet<SeenKey> {
    let Some(s) = s else {
        return HashSet::new();
    };
    let idea = EntryKind::Idea.as_str();
    let (ideas, rest): (Vec<&Cand>, Vec<&Cand>) = cands.iter().partition(|c| c.kind == idea);
    let keys = |cs: &[&Cand]| -> Vec<SeenKey> { cs.iter().map(|c| seen_key(targets, c)).collect() };
    let (rest, ideas) = (keys(&rest), keys(&ideas));
    let r = async {
        let mut m = seen_revs(&s.db, &s.touch.id, s.touch.epoch, &rest).await?;
        m.extend(seen_revs_any_epoch(&s.db, &s.touch.id, &ideas).await?);
        Ok::<_, StoreError>(m)
    };
    match r.await {
        Ok(m) => m.into_keys().collect(),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "recall: показанное сессии не прочитано, без фильтра повторов"
            );
            HashSet::new()
        }
    }
}

/// При повторном resume скрывает только записи, показанные в той же или новее ревизии в любой
/// прежней эпохе. Сбой чтения — WARN и полный пакет восстановления.
async fn shown_before_resume(
    s: Option<&RequestSession>,
    targets: &[SearchTarget],
    cands: &[&Cand],
) -> HashSet<SeenKey> {
    let Some(s) = s else {
        return HashSet::new();
    };
    let keys: Vec<SeenKey> = cands.iter().map(|c| seen_key(targets, c)).collect();
    match seen_revs_any_epoch(&s.db, &s.touch.id, &keys).await {
        Ok(revs) => cands
            .iter()
            .filter_map(|c| {
                let key = seen_key(targets, c);
                (revs.get(&key).is_some_and(|shown| *shown >= c.rev)).then_some(key)
            })
            .collect(),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "recall: ревизии прежних показов не прочитаны, полный пакет resume"
            );
            HashSet::new()
        }
    }
}

/// Отметки показа ответа в `session_seen` ([`record`]): подсказки записей — часть
/// [`RECALL_PART`] с ревизией записи (без строк файлов и окружения). Показ очереди разбора (M7.1
/// §4.5 п. 1) — отметка [`queue_mark`] с числом идей очереди: у строки очереди `prompt` (`line`) —
/// вместо отметки подсказки (строка — об очереди, а не показ идеи: подсказка-идея по близости к
/// запросу для её первой идеи остаётся), у раздела `### Идеи на разбор` дайджеста
/// (`digest_queue` — длина очереди) — вместе с отметками его идей.
fn seen_items(
    targets: &[SearchTarget],
    shown: &[&Cand],
    line: Option<&QueueLine>,
    digest_queue: Option<usize>,
) -> Vec<SeenItem> {
    let is_line = |c: &Cand| line.is_some_and(|q| q.is(c));
    let queue = match (line, digest_queue) {
        (Some(q), _) => shown
            .iter()
            .find(|c| is_line(c))
            .map(|c| queue_mark(targets, c, q.total)),
        (None, Some(n)) => shown
            .iter()
            .find(|c| c.reason == REASON_IDEA_REVIEW)
            .map(|c| queue_mark(targets, c, n)),
        (None, None) => None,
    };
    shown
        .iter()
        .filter(|c| c.reason != REASON_FILE && c.reason != REASON_ENVIRONMENT && !is_line(c))
        .map(|c| SeenItem {
            key: seen_key(targets, c),
            rev: c.rev,
        })
        .chain(queue)
        .collect()
}

/// Учёт показа: `session_seen` (с касанием сессии; отметки — [`seen_items`]) и выданные токены
/// `session_tokens` (M4.5 §9.5) одной транзакцией базы сессии, `usage` в базах целей. Сбой — WARN.
async fn record(
    s: Option<&RequestSession>,
    targets: &[SearchTarget],
    user: Id,
    event: Event,
    shown: &[&Cand],
    items: &[SeenItem],
    tokens: &[TokenCount],
) {
    if let Some(s) = s {
        let r = if items.is_empty() && tokens.is_empty() {
            touch_session(&s.db, &s.touch).await
        } else {
            mark_seen_with_tokens(&s.db, &s.touch, items, tokens).await
        };
        if let Err(e) = r {
            tracing::warn!(error = %e, "recall: учёт сессии не выполнен");
        }
    }
    let mut by_target: HashMap<usize, Vec<UsageEvent>> = HashMap::new();
    for c in shown.iter().filter(|c| c.reason != REASON_ENVIRONMENT) {
        by_target.entry(c.target).or_default().push(UsageEvent {
            user_id: user,
            session_id: s.map(|s| s.touch.id.clone()),
            target: c.tref,
            event: UsageKind::RecallShown,
            source: Some(event.source()),
        });
    }
    for (i, events) in by_target {
        if let Err(e) = record_usages(&targets[i].db, &events).await {
            tracing::warn!(error = %e, "recall: показы не записаны в usage");
        }
    }
}

/// Предел подсказок раздела `title`: у пакета под задачу — свои (§9.4), у дайджеста — по
/// разделу (`entries` — `recall.digest_entries`, M6 §8), у разделов без заголовка — строки
/// словаря, подсказки-задачи `prompt` ([`TASK_HINTS_MAX`], M6.6 §3.4), идеи или общий предел
/// события `limit`.
fn section_limit(
    event: Event,
    title: Option<&str>,
    cands: &[Cand],
    limit: usize,
    ideas_max: usize,
    entries: usize,
    rules_max: usize,
) -> usize {
    // правила проекта — свой предел `rules_max`, как у Rules (M9.1, правила проекта §6.6)
    if event == Event::Brief {
        return match title {
            Some(SECTION_RULES | SECTION_PROJECT_RULES) => rules_max,
            Some(SECTION_TERMS) => BRIEF_TERMS_MAX,
            _ => BRIEF_ENTRIES_MAX,
        };
    }
    // пакет разбора идей: очередь уже отобрана по `limit` ([`review_pack`])
    if event == Event::IdeaReview {
        return usize::MAX;
    }
    match title {
        Some(SECTION_RULES | SECTION_PROJECT_RULES) => rules_max,
        Some(SECTION_ENVIRONMENT) => ENVIRONMENT_MAX,
        Some(SECTION_SOLUTION) => SOLUTION_ROOT_MAX,
        Some(_) => entries,
        None if cands.iter().any(|c| c.reason == REASON_GLOSSARY) => TERM_HINTS_MAX,
        None if cands.iter().any(|c| c.reason == REASON_TASK) => TASK_HINTS_MAX,
        None if cands
            .iter()
            .any(|c| matches!(c.reason, REASON_IDEA | REASON_IDEA_REVIEW)) =>
        {
            ideas_max
        }
        None => limit,
    }
}

/// Раскладка отобранных разделов в разделы упаковки и подсказки каждого (у строк, что не
/// подсказки записей — уведомления, словарь, открытые вопросы, карта кода, — пустой список: ни
/// `session_seen`, ни `usage`). Уведомления — первыми; в пакете восстановления — после задач,
/// ответов и решений (§9.2), а если других разделов нет — в конце. Открытые вопросы — после
/// ответов (в пакете — вместе с уведомлениями), за ними — раздел `### Идеи` (`ideas`,
/// строка-указание — в заголовке [`ideas_section_head`]: она выводится, только если вошла хоть
/// одна идея; есть идея очереди разбора — раздел [`SECTION_IDEAS_REVIEW`] со строкой
/// [`IDEAS_REVIEW_HINT`], M6.5 §7), строки словаря, проверенных команд и карты кода и мини-карта
/// [`SECTION_CODE_MAP`] — после правил. Строка открытых задач — сразу за задачами, с тем же
/// заголовком [`SECTION_TASKS`]: упаковка его не повторяет, а если строки задач не вошли или их
/// нет, заголовок выводится у неё (M6.6 §4.2); за ней — строка плана из идей. Раздел пакета
/// `idea_review` — со строкой шагов разбора [`IDEA_REVIEW_STEPS`] в заголовке.
/// `rules_reserved` — разделы правил ([`RULE_SECTIONS`]) — резерв сверх бюджета (дайджест и пакет
/// восстановления, M6 §8; у `brief` — L0 правил в бюджете). Раздел правил проекта — со строкой
/// [`PROJECT_RULES_NOTE`] в заголовке, строки после правил — за последним из разделов правил
/// (M9.1, правила проекта §6.1); без раздела правил проекта — за `### Правила`, как прежде.
fn arrange<'c>(
    recovery: bool,
    rules_reserved: bool,
    lines: Lines,
    ideas: Vec<&'c Cand>,
    chosen: Vec<(Option<&'static str>, Vec<&'c Cand>)>,
) -> (Vec<Section>, Vec<Vec<&'c Cand>>) {
    let Lines {
        notices,
        protocol,
        stale_lines,
        mut open_line,
        open_tasks,
        plan_line,
        ideas_queue,
        after_rules,
        code_line,
        code_map,
        rules_hidden,
        rules_cut,
        project_rules_hidden,
        project_rules_cut,
        snapshot,
        handoff,
        roots_more,
        mut works_line,
        check_line,
        ..
    } = lines;
    let mut snapshot = snapshot;
    let mut handoff = handoff;
    let mut out = Arranged::default();
    let mut ideas = ideas;
    let mut notices = Some(notices);
    // действующий протокол (M8.7 §5.2) — сразу за уведомлениями, резерв вне бюджета
    let mut protocol = protocol;
    let mut stale_lines = Some(stale_lines).filter(|l| !l.is_empty());
    if !recovery {
        out.line(None, notices.take().unwrap_or_default(), KEEP_MANDATORY);
        out.protocol(&mut protocol);
    }
    // строки после правил — за последним из разделов правил (M9.1, правила проекта §6.1)
    let last_rules = chosen
        .iter()
        .rposition(|(t, _)| t.is_some_and(|t| RULE_SECTIONS.contains(&t)));
    for (k, (title, cands)) in chosen.into_iter().enumerate() {
        if recovery
            && notices.is_some()
            && !matches!(
                title,
                Some(SECTION_TASKS | SECTION_ANSWERS | SECTION_DECISIONS)
            )
        {
            out.notices(&mut notices, &mut protocol, &mut open_line);
        }
        // строки-действия о застое задач сессии (M8.7 §3.3) — первыми в разделе задач, с его
        // заголовком (упаковка его не повторяет) и стойкостью обязательных строк
        if title == Some(SECTION_TASKS)
            && let Some(l) = stale_lines.take()
        {
            out.line(Some(SECTION_TASKS), l, KEEP_MANDATORY);
            out.omit_last(OMIT_STALE_TASKS);
        }
        // пакет разбора идей и правила проекта: строка — под заголовком, выводится вместе с ним
        let head = match title {
            Some(SECTION_IDEAS_REVIEW) => {
                Some(format!("{SECTION_IDEAS_REVIEW}\n{IDEA_REVIEW_STEPS}"))
            }
            Some(SECTION_PROJECT_RULES) => Some(project_rules_head()),
            t => t.map(str::to_string),
        };
        let mut sec = Section::new(head, cands.iter().map(|c| c.block.clone()).collect());
        sec.reserved = rules_reserved && title.is_some_and(|t| RULE_SECTIONS.contains(&t));
        sec.keep = keep_of(title);
        sec.omit = omit_of(title);
        if title == Some(SECTION_TRAPS_DIGEST) {
            // первая ловушка — выше обязательных строк: шаг (2) её не снимает (решения контролёра
            // по 421b75d, 2б)
            sec.keep_head = Some(KEEP_FIRST_TRAP);
        }
        if title == Some(SECTION_RULES) && rules_cut && !cands.is_empty() {
            sec.blocks.push(RULES_SHORT_NOTE.to_string());
        }
        if title == Some(SECTION_RULES) && rules_hidden > 0 {
            sec.blocks.push(rules_hidden_line(rules_hidden));
        }
        if title == Some(SECTION_PROJECT_RULES) && project_rules_cut && !cands.is_empty() {
            sec.blocks.push(RULES_SHORT_NOTE.to_string());
        }
        if title == Some(SECTION_PROJECT_RULES) && project_rules_hidden > 0 {
            sec.blocks
                .push(project_rules_hidden_line(project_rules_hidden));
        }
        // корни сверх предела — строкой в конце раздела, в его бюджете (M7.5 §8.9 п. 1)
        if title == Some(SECTION_SOLUTION) && roots_more > 0 && !cands.is_empty() {
            sec.blocks.push(solution_roots_more(
                roots_more,
                crate::agent_setup::Lang::Ru,
            ));
        }
        out.packed.push(sec);
        out.picked.push(cands);
        if title == Some(SECTION_TASKS)
            && let Some(l) = &open_tasks
        {
            // строка раздела задач — всегда с его заголовком: вошли строки задач — заголовок не
            // повторяется (`pack_sections` продолжает раздел), не вошли или их нет — он у строки
            // (ревью задачи 3, M2); снимается раньше обязательных строк (M6.6 §4.2)
            out.line(Some(SECTION_TASKS), vec![l.clone()], KEEP_POINTERS);
            out.omit_last(OMIT_OPEN_TASKS);
        }
        if title == Some(SECTION_TASKS)
            && let Some(l) = &plan_line
        {
            out.line(None, vec![l.clone()], KEEP_POINTERS);
            out.omit_last(OMIT_PLAN);
        }
        // передача дел (M8.5 §3 п. 1) — сразу за задачами, со стойкостью обязательных строк
        // ([`handoff`]): в пределе канала её блоки (старые сессии — первыми) снимаются после
        // указателей и индексов
        if title == Some(SECTION_TASKS)
            && let Some(h) = handoff.take()
        {
            out.line(Some(&h.title), h.blocks, KEEP_MANDATORY);
            out.omit_last(OMIT_HANDOFF);
        }
        if title == Some(SECTION_ANSWERS)
            && !recovery
            && let Some(line) = open_line.take()
        {
            out.line(Some(SECTION_OPEN_QUESTIONS), vec![line], KEEP_POINTERS);
            out.omit_last(OMIT_OPEN_QUESTIONS);
        }
        if title == Some(SECTION_ANSWERS) && !recovery && !ideas.is_empty() {
            // очередь разбора (M6.5 §7) — свой заголовок и строка-указание
            let (head, review) = ideas_section_head(&ideas, ideas_queue);
            let mut sec = Section::new(Some(head), ideas.iter().map(|c| c.block.clone()).collect());
            sec.keep = KEEP_MANDATORY;
            sec.omit = Some(if review {
                (OMIT_REVIEW_QUEUE.0.into(), OMIT_REVIEW_QUEUE.1.into())
            } else {
                ("идей".into(), "memory_search kinds=[idea]".into())
            });
            out.packed.push(sec);
            out.picked.push(std::mem::take(&mut ideas));
        }
        // строка внутренних работ (M7.3 §6.3 п. 5) — после строки идей
        if title == Some(SECTION_ANSWERS)
            && !recovery
            && let Some(l) = works_line.take()
        {
            out.line(None, vec![l], KEEP_POINTERS);
            out.omit_last(OMIT_WORKS);
        }
        // строка регрессии ночной проверки (M7.3 §6.5 п. 7) — после строк идей и работ
        if title == Some(SECTION_ANSWERS)
            && !recovery
            && let Some(l) = &check_line
        {
            out.line(None, vec![l.clone()], KEEP_MANDATORY);
            out.omit_last(OMIT_CHECK);
        }
        // снимок сессии — после ответов и идей; в пакете восстановления — после решений и
        // уведомлений: задачи, ответы, доступы и идеи он не вытесняет (M6 §8а)
        if (title == Some(SECTION_ANSWERS) && !recovery)
            || (title == Some(SECTION_DECISIONS) && recovery)
        {
            if recovery {
                out.notices(&mut notices, &mut protocol, &mut open_line);
            }
            if let Some(mut sn) = snapshot.take() {
                // Пометка об автоматическом извлечении обязательна для любой строки журнала.
                // В общем бюджете pack_sections может пропустить длинный блок и взять
                // короткий за ним. Оплачиваем пометку вместе с заголовком при любом выборе.
                let has_state = sn.blocks.len() > 1;
                if has_state {
                    sn.title.push('\n');
                    sn.title.push_str(&sn.blocks.remove(0));
                }
                out.line(Some(&sn.title), sn.blocks, 0);
                if has_state && let Some(section) = out.packed.last_mut() {
                    section.keep_head = Some(KEEP_SNAPSHOT);
                }
                out.omit_last(OMIT_SNAPSHOT);
            }
        }
        if Some(k) == last_rules {
            // строки словаря и проверенных команд — по разделу на строку: свой адрес снятого
            for (l, omit) in &after_rules {
                out.line(None, vec![l.clone()], KEEP_POINTERS);
                out.omit_last(*omit);
            }
            if let Some(l) = &code_line {
                let mut sec = Section::new(None, vec![l.clone()]);
                sec.reserved = rules_reserved;
                sec.keep = KEEP_POINTERS;
                out.packed.push(sec);
                out.picked.push(Vec::new());
            }
            if !code_map.is_empty() {
                out.line(Some(SECTION_CODE_MAP), code_map.clone(), 0);
            }
        }
    }
    // пакет восстановления без раздела после трёх первых: уведомления и вопросы не теряются
    out.notices(&mut notices, &mut protocol, &mut open_line);
    (out.packed, out.picked)
}

/// Адрес снятых строк-действий о застое задач сессии (M8.7 §3.3).
const OMIT_STALE_TASKS: Omit = ("строк о застое задач", "memory_search kinds=[task]");

/// Стойкость к пределу вывода (ревью 8a, C1; [`Section::keep`]): обязательные строки ТС-2 —
/// уведомления, задачи, ответы, идеи.
const KEEP_MANDATORY: u8 = 3;
/// Первая строка состояния важнее указателя на полную запись, но уступает задачам и ответам.
const KEEP_SNAPSHOT: u8 = 2;
/// Первая (самая новая) ловушка: шаг (2) снимает её последней — после обязательных строк.
const KEEP_FIRST_TRAP: u8 = 4;
/// Строки-указатели: открытые задачи и вопросы, строки после правил (словарь, проверенные
/// команды, карта кода) и ловушки; при снятии — с конца, то есть открытые задачи и вопросы —
/// последними.
const KEEP_POINTERS: u8 = 1;

/// Стойкость раздела дайджеста: обязательные — [`KEEP_MANDATORY`], ловушки — [`KEEP_POINTERS`],
/// прочие (решения, окружение, корни, revisit, changelog, разделы `brief`) — 0.
fn keep_of(title: Option<&str>) -> u8 {
    match title {
        Some(SECTION_TASKS | SECTION_ANSWERS) => KEEP_MANDATORY,
        Some(SECTION_TRAPS_DIGEST) => KEEP_POINTERS,
        _ => 0,
    }
}

/// Адрес снятой строки снимка сессии: сам снимок — на странице сессии WebUI.
const OMIT_SNAPSHOT: Omit = ("строк снимка сессии", "WebUI «Сессии»");

/// Адрес снятых блоков «Прошлой работы» (M8.5): сессии и их снимки — WebUI и `zam sessions`.
const OMIT_HANDOFF: Omit = ("строк прошлой работы", "WebUI «Сессии»");

/// Адрес снятой строки регрессии ночной проверки памяти (M7.3 §6.5 п. 7).
const OMIT_CHECK: Omit = ("строк проверки памяти", "zam check report");

/// Адрес снятой строки открытых вопросов.
const OMIT_OPEN_QUESTIONS: Omit = ("строк открытых вопросов", "memory_search kinds=[question]");

/// Адрес снятой строки плана из идей.
const OMIT_PLAN: Omit = ("строк плана из идей", "memory_search kinds=[task]");

/// Адрес снятой строки внутренних работ (M7.3 §6.3 п. 5) — сам пакет.
const OMIT_WORKS: Omit = ("строк внутренних работ", "memory_recall event=work");

/// Строка внутренних работ дайджеста (M7.3 §6.3 п. 5): работы агента `queued` пространств личной
/// базы запроса у видов с действующим режимом `agent` ([`crate::works::queue::digest_line`]) и
/// старейшая из них (цель отметки показа) — только на **первом** `session_start` сессии: у
/// сессии ещё нет учёта `session_start` и `recovery` (хуки) и нет отметки показа строки
/// [`zam_store::works::WORKS_LINE_PART`] (её ставит учёт ответа — и у вызова из MCP, где учёт —
/// событие `mcp`); без сессии — строка есть. К запросу и после сжатия — нет. Сбой чтения — WARN и
/// строки нет.
async fn works_line(
    st: &AppState,
    user: Id,
    health: &Health<'_>,
    session: Option<&RequestSession>,
    deadline: &mut Deadline,
) -> Option<(String, Id)> {
    if !st.works().enabled {
        return None;
    }
    if let Some(s) = session {
        match deadline
            .step(zam_store::session_tokens(&s.db, &s.touch.id))
            .await?
        {
            Ok(t) if !t.contains_key("session_start") && !t.contains_key("recovery") => {}
            Ok(_) => return None,
            Err(e) => {
                tracing::warn!(error = %e, "recall: учёт сессии не прочитан, без строки работ");
                return None;
            }
        }
        let shown =
            zam_store::seen_entry_ids(&s.db, &s.touch.id, user, zam_store::works::WORKS_LINE_PART);
        match deadline.step(shown).await? {
            Ok(ids) if ids.is_empty() => {}
            Ok(_) => return None,
            Err(e) => {
                tracing::warn!(error = %e, "recall: показ строки работ не прочитан, без строки");
                return None;
            }
        }
    }
    let targets = health.targets();
    let i = targets
        .iter()
        .position(|t| t.owner == user && t.solution.is_none())?;
    if !health.alive[i] {
        return None;
    }
    let t = &targets[i];
    let spaces: Vec<Id> = t
        .spaces
        .iter()
        .filter(|s| s.kind != SpaceKind::Human)
        .map(|s| s.id)
        .collect();
    let line =
        crate::works::queue::digest_line(st, user, &t.db, &spaces, crate::agent_setup::Lang::Ru);
    match deadline.step(line).await? {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(error = %e, "recall: очередь внутренних работ не прочитана");
            None
        }
    }
}

/// Адрес снятой строки открытых задач (M6.6 §4.2).
const OMIT_OPEN_TASKS: Omit = ("строк открытых задач", "memory_search kinds=[task]");

/// Адрес снятых пределом вывода идей очереди разбора: раздела дайджеста [`SECTION_IDEAS_REVIEW`]
/// и строки очереди к `prompt` (M6.6 §3.5; ревью задачи 14, M2) — пакет разбора.
const OMIT_REVIEW_QUEUE: Omit = ("идей на разбор", "memory_recall event=idea_review");

/// Адрес идей пакета `idea_review`, снятых пределом вывода канала ([`omit_of`]): тот же пакет с
/// меньшим `limit`.
const OMIT_IDEAS_REVIEW: Omit = (
    "идей на разбор",
    "memory_recall event=idea_review с меньшим limit",
);

/// Адрес снятого блока `(что, где полностью)` — строка «не показано — <что>: N (<где>)».
type Omit = (&'static str, &'static str);
/// Адрес снятой строки словаря.
const OMIT_GLOSSARY: Omit = ("строк словаря", "memory_search kinds=[term]");
/// Адрес снятой строки проверенных команд — заметки решения.
const OMIT_VERIFIED: Omit = ("строк проверенных команд", "memory_tree");

/// Заголовок раздела ловушек дайджеста.
const SECTION_TRAPS_DIGEST: &str = "### Ловушки и сбои";

/// Строка о блоках раздела, снятых пределом вывода (повторное ревью 8a, 2в): что и где полностью.
fn omit_of(title: Option<&str>) -> Option<(String, String)> {
    let (what, whole) = match title? {
        SECTION_TASKS => ("задач", "memory_search kinds=[task]"),
        SECTION_ANSWERS => ("ответов человека", "memory_search kinds=[question]"),
        SECTION_DECISIONS => ("решений", "memory_search kinds=[insight]"),
        SECTION_TRAPS_DIGEST => ("ловушек", "memory_search kinds=[insight]"),
        "### Пересмотреть (revisit)" => {
            ("записей revisit", "memory_search kinds=[insight]")
        }
        "### Последние изменения" => {
            ("изменений", "memory_search kinds=[changelog]")
        }
        SECTION_SOLUTION => ("корней решения", "memory_tree"),
        SECTION_ENVIRONMENT => ("записей окружения", "memory_vault"),
        SECTION_IDEAS_REVIEW => OMIT_IDEAS_REVIEW,
        _ => return None,
    };
    Some((what.to_string(), whole.to_string()))
}

/// Накопитель [`arrange`].
#[derive(Default)]
struct Arranged<'c> {
    packed: Vec<Section>,
    picked: Vec<Vec<&'c Cand>>,
}

impl Arranged<'_> {
    /// Раздел строк, что не подсказки записей.
    fn line(&mut self, title: Option<&str>, blocks: Vec<String>, keep: u8) {
        let mut sec = Section::new(title.map(str::to_string), blocks);
        sec.keep = keep;
        self.packed.push(sec);
        self.picked.push(Vec::new());
    }

    /// Строка о снятом у последнего раздела: `(что, где)`.
    fn omit_last(&mut self, omit: (&str, &str)) {
        if let Some(s) = self.packed.last_mut() {
            s.omit = Some((omit.0.to_string(), omit.1.to_string()));
        }
    }

    /// Раздел действующего протокола (M8.7 §5.2), если ещё не выведен: резерв сверх бюджета, как
    /// Rules, — предел канала его не снимает (снимаются правила, [`pack_limited`]).
    fn protocol(&mut self, protocol: &mut Option<(String, String)>) {
        if let Some((title, text)) = protocol.take() {
            let mut sec = Section::new(Some(title), vec![text]);
            sec.reserved = true;
            sec.keep = KEEP_MANDATORY;
            self.packed.push(sec);
            self.picked.push(Vec::new());
        }
    }

    /// Уведомления (за ними — раздел действующего протокола) и строка открытых вопросов, если ещё
    /// не выведены.
    fn notices(
        &mut self,
        notices: &mut Option<Vec<String>>,
        protocol: &mut Option<(String, String)>,
        open_line: &mut Option<String>,
    ) {
        if let Some(n) = notices.take() {
            self.line(None, n, KEEP_MANDATORY);
        }
        self.protocol(protocol);
        if let Some(l) = open_line.take() {
            self.line(Some(SECTION_OPEN_QUESTIONS), vec![l], KEEP_POINTERS);
            self.omit_last(OMIT_OPEN_QUESTIONS);
        }
    }
}

/// Родитель сессии субагента из `brief` (M7.6 §9.3 п. 3, CR-23): `parent` (не пустой, по правилу
/// id сессии, не сама сессия) пишется касанием учёта ([`record`], без лишней транзакции записи —
/// бюджет хука `subagent-start` прежний), только если у строки сессии родителя нет (строки ещё нет
/// — касание её создаёт). Другой записанный родитель не меняется (DEBUG), сбой чтения — тоже
/// DEBUG: ответ прежний.
async fn brief_parent(s: &mut RequestSession, parent: Option<&str>) {
    let Some(parent) = parent.map(str::trim) else {
        return;
    };
    if parent == s.touch.id || zam_store::check_session_id(parent).is_err() {
        return;
    }
    match zam_store::get_session(&s.db, &s.touch.id).await {
        Ok(Some(row)) if row.parent_id.as_deref().is_some_and(|p| p != parent) => {
            tracing::debug!(
                session = %s.touch.id,
                parent,
                prev = row.parent_id.as_deref().unwrap_or_default(),
                "recall: brief — у сессии другой родитель, не меняется"
            );
        }
        Ok(Some(row)) if row.parent_id.is_some() => {}
        Ok(_) => s.touch.parent_id = Some(parent.to_string()),
        Err(e) => tracing::debug!(error = %e, "recall: brief — родитель сессии не прочитан"),
    }
}

/// `POST /recall`.
pub async fn recall(
    state: State<AppState>,
    p: Principal,
    headers: HeaderMap,
    origin: Option<Extension<McpOrigin>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    recall_with(state, p, headers, origin, body, Accounting::Normal).await
}

/// [`recall`] с учётом выдачи `acc` (M7.3 §6.5 п. 2): [`Accounting::Off`] (ночная проверка
/// памяти) — без сессии (ни касания, ни новой эпохи, ни фильтра показанного) и без учёта показа
/// (`session_seen`, `session_tokens`, `usage`); отбор подсказок — тот же. У обработчика axum
/// лишнего параметра быть не может — как пара `search`/`search_with`.
pub(crate) async fn recall_with(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    origin: Option<Extension<McpOrigin>>,
    body: Result<Bytes, BytesRejection>,
    acc: Accounting,
) -> Result<Json<Value>, ApiError> {
    let t0 = Instant::now();
    let mut req: RecallReq = json_body(body)?;
    if req
        .budget_tokens
        .is_some_and(|b| !(1..=BUDGET_MAX).contains(&b))
    {
        return Err(ApiError::BadRequest(format!(
            "budget_tokens: от 1 до {BUDGET_MAX}"
        )));
    }
    if req
        .output_limit
        .is_some_and(|l| !(1..=OUTPUT_LIMIT_MAX).contains(&l.max))
    {
        return Err(ApiError::BadRequest(format!(
            "output_limit.max: от 1 до {OUTPUT_LIMIT_MAX}"
        )));
    }
    // больше предела — урезается до него (M8.7 §2.3: хук шлёт остаток своего срока, до 10 с, и
    // 400 сводил его сбор к `recall.timeout_ms`); 0 — 400
    if req.timeout_ms == Some(0) {
        return Err(ApiError::BadRequest(
            "timeout_ms: от 1 (больше max(recall.max_timeout_ms, recall.timeout_ms) — урезается)"
                .into(),
        ));
    }
    // срок справки препроцессинга — поле как есть: его предел — `preprocess.budget_ms`, а не
    // `recall.max_timeout_ms` (W1)
    let deep_timeout_ms = req.timeout_ms;
    req.timeout_ms = req
        .timeout_ms
        .map(|t| t.min(timeout_field_max(&st.cfg.recall)));
    if req.rules_in_budget == Some(true)
        && !matches!(req.event, Event::SessionStart | Event::Recovery)
    {
        return Err(ApiError::BadRequest(
            "rules_in_budget: только у session_start и recovery".into(),
        ));
    }
    if req.deep == Some(true) && req.event != Event::Prompt {
        return Err(ApiError::BadRequest("deep: только у event prompt".into()));
    }
    if req.trace == Some(true) && req.deep != Some(true) {
        return Err(ApiError::BadRequest("trace: только вместе с deep".into()));
    }
    if let Some(variant) = req.variant.as_deref() {
        if crate::preprocess::Profile::parse(variant).is_none() {
            return Err(ApiError::BadRequest("variant: m8.4 или v2".into()));
        }
        if req.trace != Some(true) {
            return Err(ApiError::BadRequest(
                "variant: только вместе с trace".into(),
            ));
        }
    }
    if req.event == Event::IdeaReview
        && req
            .limit
            .is_some_and(|l| !(1..=IDEA_REVIEW_LIMIT_MAX).contains(&l))
    {
        return Err(ApiError::BadRequest(format!(
            "limit: от 1 до {IDEA_REVIEW_LIMIT_MAX}"
        )));
    }
    let area = zam_store::normalize_area(req.area.as_deref());
    if area.as_ref().is_some_and(|a| {
        a.chars().count() > zam_store::AREA_MAX_CHARS || a.chars().any(char::is_control)
    }) {
        return Err(ApiError::BadRequest(format!(
            "area: до {} печатных символов",
            zam_store::AREA_MAX_CHARS
        )));
    }
    if let Some(g) = &req.solution
        && g.trim().parse::<zam_core::SolutionGuid>().is_err()
    {
        return Err(ApiError::BadRequest("solution: GUID решения".into()));
    }
    // сессия: некорректный id — 400; сбой её базы подсказки не валит (без учёта повторов)
    let mut session = match seen_session(
        &st,
        &p,
        &headers,
        origin.as_deref(),
        req.session_id.as_deref(),
    )
    .await
    {
        // неявная сессия MCP (M6 §7.1) — без отметок, фильтра повторов и учёта
        Ok(s) => explicit_only(s),
        // некорректный id — 400, несуществующий пользователь (`X-Zam-User`) — 404
        Err(e @ (ApiError::BadRequest(_) | ApiError::NotFound)) => return Err(e),
        Err(e) => {
            tracing::warn!(error = %e, "recall: база сессии недоступна, без учёта повторов");
            None
        }
    };
    // без учёта (ночная проверка памяти): как запрос без сессии
    if !acc.records() {
        session = None;
    }
    // строка сессии до касания этим запросом (M8.7 §3.3, §5.2) — до новой эпохи и учёта: её
    // `last_seen_at` — последнее обращение сессии, `agent` — шаблон действующего протокола. Хук
    // регистрирует сессию параллельно с `/recall`, так что изредка это уже момент регистрации —
    // строка-действие тогда опирается на «сейчас» (решение исполнителя M8.7: отдельной метки
    // работы у сессии нет). Сбой чтения — без строк о застое (WARN)
    let prior = match (&session, req.event) {
        (Some(s), Event::SessionStart | Event::Recovery) => {
            zam_store::get_session(&s.db, &s.touch.id)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "recall: строка сессии не прочитана");
                    None
                })
        }
        _ => None,
    };
    let block = block_state(&st, &req).await;
    // эпоха сессии до новой эпохи этого запроса: в неё — подтверждённые показы (M8.10 §4.2)
    let pre_epoch = session.as_ref().map(|s| s.touch.epoch);
    // новая эпоха не записалась (M6 §7.2): ответ без фильтра повторов текущей эпохи
    let mut epoch_failed = false;
    if let Some(s) = &mut session {
        // известное из тела дописывается в сессию
        if let Some(g) = &req.solution {
            s.touch.solution_guid = g.trim().parse().ok();
        }
        if area.is_some() {
            s.touch.area = area.clone();
        }
        // новая эпоха `session_seen` (M6 §7.2) — до чтения показанного и отметок ответа
        let new_epoch = req.event == Event::Recovery
            || (req.event == Event::SessionStart
                && req
                    .source
                    .as_deref()
                    .is_some_and(|src| EPOCH_SOURCES.contains(&src.trim())));
        if new_epoch {
            #[cfg(feature = "test-hooks")]
            let r = if s.touch.id.starts_with(TEST_EPOCH_FAIL_PREFIX) {
                Err(StoreError::Corrupt("тестовый сбой новой эпохи".into()))
            } else {
                bump_epoch(&s.db, &s.touch.id).await
            };
            #[cfg(not(feature = "test-hooks"))]
            let r = bump_epoch(&s.db, &s.touch.id).await;
            match r {
                Ok(e) => s.touch.epoch = e,
                Err(e) => {
                    tracing::warn!(error = %e, "recall: новая эпоха сессии не записана");
                    epoch_failed = true;
                }
            }
        }
    }
    // `brief` с явной сессией (M7.6 §9.3 п. 3, CR-23): пустой родитель строки сессии —
    // `parent_id` тела; другой записанный не меняется, самоссылка не пишется, ответ прежний
    if req.event == Event::Brief
        && let Some(s) = &mut session
    {
        brief_parent(s, req.parent_id.as_deref()).await;
    }
    // пакет внутренней работы (M7.3 §6.3 п. 3): захват работы сессией — свой путь, без
    // подсказок, A/B и показов в `usage`; решение тела сильнее заголовка
    if req.event == Event::Work {
        let mut sh = headers.clone();
        if req.solution.is_some() {
            sh.remove(SOLUTION_HEADER);
        }
        let w = super::works::PackageReq {
            session,
            kind: req.kind.as_deref(),
            budget: req.budget_tokens,
            solution: req.solution.clone(),
            mcp: origin.is_some(),
        };
        let v = super::works::package(&st, &p, &sh, w).await?;
        return Ok(Json(v));
    }
    // контрольная группа агентного A/B (M6 §12): хукам — пустой `text` (сбор идёт как обычно,
    // учёт — вызов без токенов); инструмент MCP агент зовёт сам — ему как обычно. Сбой чтения
    // — WARN, не контрольная группа
    // пакет разбора идей — явный вызов агента или `zam idea queue`, не подсказка хука: без A/B
    let holdout = match (&session, origin.is_none() && req.event != Event::IdeaReview) {
        (Some(s), true) => session_holdout(&s.db, &s.touch.id, req.parent_id.as_deref())
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "recall: признак holdout сессии не прочитан");
                false
            }),
        _ => false,
    };
    let user = target_user_id(&st, &p, &headers)?;
    // R5: настройки пользователя (`hooks.<тип>`, `ideas.proactive`) одним чтением (кэш процесса,
    // M6.6 §5.3); сбой чтения — всё включено (подсказки не валятся)
    let flags = match cached_user_flags(&st, user).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "recall: настройки пользователя не прочитаны");
            UserFlags::defaults(st.cfg.ideas.default_mode)
        }
    };
    let hooks = flags.hooks;
    // правил в дайджесте и пакетах — не меньше порога числа пользователя (`rules.warn_count`),
    // токенов раздела Rules дайджеста — не больше `max(4000, rules.warn_tokens)`
    let rules_max = flags.rules_max();
    let rules_tokens = flags.rules_tokens_max();
    // N4: тип выключен на сервере — пустой `text`, показ не учитывается (сессия касается)
    let enabled = req.event.hook_kind().is_none_or(|k| hooks.enabled(k));
    // пакет восстановления (§9.2): `event: recovery` (без гейта) или `session_start` после
    // `compact` и `resume`; у хука выключенный `recovery` — обычный дайджест
    let recovery = req.event == Event::Recovery
        || (req.event == Event::SessionStart
            && hooks.enabled("recovery")
            && req
                .source
                .as_deref()
                .is_some_and(|s| RECOVERY_SOURCES.contains(&s.trim())));
    let brief_event = req.event == Event::Brief;
    // карта кода (M5.6 §10): сервер с картой и тип подсказок `code_map` пользователя
    // `session_start` — всегда хук; `recovery`/`brief` — хук, если прислал `code_map`
    // (ревью задачи 6, M2: явные вызовы REST/MCP/CLI тип подсказок не гасит, §10)
    let from_hook = req.event == Event::SessionStart || req.code_map.is_some();
    let code_on = st.cfg.code.enabled
        && (!from_hook || (hooks.enabled("code_map") && req.code_map != Some(false)));
    let budget = req.budget_tokens.unwrap_or(if recovery {
        st.cfg.recall.recovery_tokens
    } else if brief_event {
        st.cfg.recall.brief_tokens
    } else if req.event == Event::IdeaReview {
        IDEA_REVIEW_BUDGET
    } else {
        st.cfg.recall.digest_tokens
    });
    // задача пакета `brief`: первые 2000 символов, длиннее — обрезка с предупреждением
    let task: Option<String> = req
        .task
        .as_deref()
        .map(str::trim)
        .filter(|t| brief_event && !t.is_empty())
        .map(|t| t.chars().take(BRIEF_TASK_MAX_CHARS).collect());
    let task_truncated = brief_event
        && req
            .task
            .as_deref()
            .is_some_and(|t| t.trim().chars().count() > BRIEF_TASK_MAX_CHARS);
    let mut sh = headers.clone();
    if req.solution.is_some() {
        // решение тела сильнее заголовка
        sh.remove(SOLUTION_HEADER);
    }
    // проект запроса вне области токена (M8.2 §1.4): 403 `/problems/token-scope` — хук
    // `session-start` называет агенту, какой токен нужен; прочие пространства вне области
    // `resolve_targets` исключает молча
    if let Some(g) = super::search::targets::request_solution(req.solution.as_deref(), &sh)? {
        super::scope::require_solution_in_scope(&st, &p, g.as_str()).await?;
    }
    let scope = ScopeReq {
        solution: req.solution.clone(),
        include_knowledge: Some(true),
        include_rules: Some(true),
        ..ScopeReq::default()
    };
    let (targets, warnings) = resolve_targets(&st, &p, &sh, &scope).await?;
    // подтверждения показа (M8.10 §4.2) — до отбора подсказок (подсказка, которую выдал прежний
    // ответ, не повторяется в этом) и в эпоху до новой эпохи запроса: подтверждённое ушло агенту
    // в прежнем контексте
    if let (Some(s), Some(acks)) = (&session, req.ack.as_deref())
        && !acks.is_empty()
    {
        let prior = RequestSession {
            touch: SessionTouch {
                epoch: pre_epoch.unwrap_or(s.touch.epoch),
                ..s.touch.clone()
            },
            db: s.db.clone(),
            explicit: s.explicit,
            via_mcp: s.via_mcp,
        };
        defer_ack::apply(&prior, user, &targets, acks).await;
    }
    let mut health = Health::new(&targets, warnings);
    if task_truncated {
        health.warnings.push(WARN_TASK_TRUNCATED.into());
    }
    if let Some(src) = req.source.as_deref() {
        tracing::debug!(event = ?req.event, source = %src, recovery, "recall");
    }
    // сбор — до срока минус резерв на учёт показа; учёт — только до полного срока; срок — из
    // тела (нативный клиент, CR-7), у хука — `recall.timeout_ms`, у явного вызова — предел поля
    let timeout = if req.deep == Some(true) {
        // с препроцессингом поле — срок справки (W1); обычные подсказки — в срок хука, не дольше
        // поля
        let base = collect_timeout(
            None,
            req.event,
            req.code_map.is_some(),
            origin.is_some(),
            &st.cfg.recall,
        );
        req.timeout_ms.map_or(base, |t| base.min(t))
    } else {
        collect_timeout(
            req.timeout_ms,
            req.event,
            req.code_map.is_some(),
            origin.is_some(),
            &st.cfg.recall,
        )
    };
    let mut total_deadline = t0 + Duration::from_millis(timeout);
    let mut deadline = Deadline {
        at: t0 + Duration::from_millis(timeout - ACCOUNTING_RESERVE_MS.min(timeout / 2)),
        expired: false,
    };
    // тестовая задержка шага сбора под сроком (CR-7): только с фичей test-hooks
    #[cfg(feature = "test-hooks")]
    {
        let ms = st.recall_delay_ms.load(std::sync::atomic::Ordering::SeqCst);
        if ms > 0 {
            let _ = deadline
                .step(tokio::time::sleep(Duration::from_millis(ms)))
                .await;
        }
    }

    // сбор кандидатов
    let mut code_section: Vec<String> = Vec::new();
    // идеи (M5.7 §6): раздел дайджеста и подсказка `prompt`, `server && user`
    let ideas_on = enabled
        && matches!(req.event, Event::SessionStart | Event::Prompt)
        && !recovery
        && ideas_enabled(&st, &flags);
    // режим идей (M6.5 §7) — владельца базы решения, одним чтением на запрос и только когда
    // нужен: раздел и подсказки идей, строка плана (и в пакете восстановления), пакет разбора
    let plan_on = enabled
        && matches!(req.event, Event::SessionStart | Event::Recovery)
        && ideas_enabled(&st, &flags);
    let mode = if ideas_on || plan_on || req.event == Event::IdeaReview {
        solution_ideas_mode(&st, &targets, user, &flags).await
    } else {
        flags.ideas_mode
    };
    let review = mode == IdeasMode::Review;
    let mut idea_cands: Vec<Cand> = Vec::new();
    // строка очереди разбора к `prompt` (M7.1 §4.5 п. 1): свой учёт показа — раз за эпоху
    // ([`ideas::review_queue_line`]), а не общий фильтр идей «любая эпоха»
    let mut evidence = HashMap::new();
    let mut queue_line: Option<QueueLine> = None;
    // строка внутренних работ дайджеста и её первая работа — отметка показа (M7.3 §6.3 п. 5)
    let mut works_mark: Option<(String, Id)> = None;
    let (mut lines, mut sections, repeatable) = match req.event {
        _ if !enabled => (Lines::default(), Vec::new(), true),
        // дайджест повторяется: после `/compact` и `resume` Claude Code шлёт тот же
        // `session_id`, а контекст агента уже потерян (показ всё равно отмечается)
        Event::SessionStart | Event::Recovery => {
            let (mut l, s) = digest(
                &st,
                &p,
                &sh,
                &req,
                recovery,
                code_on,
                plan_on && review,
                rules_max,
                rules_tokens,
                block,
                prior.as_ref(),
                &mut health,
                &mut deadline,
            )
            .await?;
            if ideas_on {
                let (c, n) =
                    digest_ideas(&st, &p, session.as_ref(), &health, &mut deadline, review).await;
                idea_cands = c;
                l.ideas_queue = n;
            }
            // строка внутренних работ (M7.3 §6.3 п. 5) — только первый `session_start` сессии
            if req.event == Event::SessionStart && !recovery {
                works_mark = works_line(&st, user, &health, session.as_ref(), &mut deadline).await;
                l.works_line = works_mark.as_ref().map(|(line, _)| line.clone());
            }
            // строка регрессии ночной проверки памяти (M7.3 §6.5 п. 7) — на первом
            // `session_start` сессии (не после сжатия, возобновления и очистки)
            if req.event == Event::SessionStart && !recovery && first_start(&req) {
                l.check_line = deadline
                    .step(crate::check::digest_line(&st, user))
                    .await
                    .flatten();
            }
            (l, s, true)
        }
        // словарь, поиск, задача, идеи — у каждого раздела свой предел (подмодуль `prompt`)
        Event::Prompt => {
            let s = session.as_ref();
            let (h, d) = (&mut health, &mut deadline);
            let (secs, queue) =
                prompt_sections(&st, &p, &sh, &req, s, ideas_on, review, &mut evidence, h, d)
                    .await?;
            queue_line = queue;
            (Lines::default(), secs, false)
        }
        Event::PostTool => {
            let rule = st.cfg.recall.post_tool_coverage;
            let diag = st.cfg.recall.post_tool_diag_words;
            let c = error_hints(&req, &rule, diag, &mut health, &mut deadline).await?;
            (Lines::default(), vec![(None, c)], true)
        }
        // у субагента свой контекст: пакет повторяется (показ отмечается)
        Event::Brief => {
            let t = task.as_deref();
            let (s, code) = brief(
                &st,
                &p,
                &sh,
                &req,
                t,
                code_on,
                rules_max,
                &mut health,
                &mut deadline,
            )
            .await?;
            code_section = code;
            (Lines::default(), s, true)
        }
        // пакет разбора идей повторяется: агент зовёт его сам (показ отмечается)
        Event::IdeaReview => {
            let (l, c) = review_pack(&st, &p, &sh, &req, mode, &mut health, &mut deadline).await?;
            (l, vec![(Some(SECTION_IDEAS_REVIEW), c)], true)
        }
        // пакет работы отдан выше ([`super::works::package`])
        Event::Work => (Lines::default(), Vec::new(), true),
    };
    if recovery {
        for (_, cands) in &mut sections {
            cands.retain(|c| !team_cand(&targets, c));
        }
    } else {
        shadow_team(&targets, &mut sections).await?;
        prepare_team(&targets, &mut sections);
    }
    // локальный препроцессинг (M8.4): после обычных подсказок — они ответ при неудаче; срок
    // запроса — срок препроцессинга
    let deep_out = if req.event == Event::Prompt && req.deep == Some(true) {
        let code = code_target(health.targets(), &req, &sh).map(|(i, g)| {
            let db = health.targets()[i].db.clone();
            (db, g.as_str().to_string())
        });
        let d = deep::run(
            &st,
            &p,
            &sh,
            &req,
            session.as_ref(),
            health.targets(),
            code,
            user,
            &flags,
            enabled,
            t0,
            deep_timeout_ms,
        )
        .await;
        if let Some(ms) = d.budget_ms {
            total_deadline = total_deadline.max(t0 + Duration::from_millis(ms));
        }
        Some(d)
    } else {
        None
    };
    let down_line = match &deep_out {
        Some(d) if !holdout => deep::down_line(session.as_ref(), user, d).await,
        _ => None,
    };
    // без повторов: показанное сессии, повторы между разделами, исключённые цели; ответ на
    // вопрос показывается сессии один раз и в повторяемом дайджесте, а в пакете восстановления —
    // снова (контекст потерян, §9.2)
    let all: Vec<&Cand> = sections.iter().flat_map(|(_, c)| c).collect();
    let incremental_resume = recovery
        && req.event == Event::SessionStart
        && req.source.as_deref().is_some_and(|s| s.trim() == "resume")
        && session.is_some()
        && pre_epoch.is_some_and(|epoch| epoch > 0)
        && !epoch_failed;
    let seen = if (recovery && !incremental_resume) || brief_event || epoch_failed {
        HashSet::new()
    } else if incremental_resume {
        shown_before_resume(session.as_ref(), &targets, &all).await
    } else if repeatable {
        let once: Vec<&Cand> = all
            .iter()
            .copied()
            .filter(|c| c.reason == REASON_ANSWER)
            .collect();
        shown(session.as_ref(), &targets, &once).await
    } else {
        shown(session.as_ref(), &targets, &all).await
    };
    let limit = match req.event {
        Event::SessionStart | Event::Recovery | Event::Brief | Event::IdeaReview | Event::Work => {
            usize::MAX
        }
        Event::Prompt => PROMPT_MAX,
        Event::PostTool => POST_TOOL_MAX,
    };
    let ideas_max = st.cfg.ideas.prompt_max as usize;
    let entries = st.cfg.recall.digest_entries;
    let mut dup: HashSet<TargetRef> = HashSet::new();
    let mut chosen: Vec<(Option<&'static str>, Vec<&Cand>)> = sections
        .iter()
        .map(|(title, cands)| {
            let per = section_limit(
                req.event, *title, cands, limit, ideas_max, entries, rules_max,
            );
            let mut team_left = team_cap(per, st.cfg.team.share);
            let mut team_tokens = (budget as f64 * st.cfg.team.share).floor() as usize;
            let chosen: Vec<&Cand> = cands
                .iter()
                .filter(|c| health.alive[c.target])
                .filter(|c| !seen.contains(&seen_key(&targets, c)))
                .filter(|c| {
                    if !team_cand(&targets, c) {
                        return true;
                    }
                    let tokens = count_tokens(&c.block);
                    if team_left == 0 || tokens > team_tokens {
                        return false;
                    }
                    team_left -= 1;
                    team_tokens -= tokens;
                    true
                })
                .filter(|c| dup.insert(c.tref))
                .take(per)
                .collect();
            (*title, chosen)
        })
        .collect();
    // строка очереди — последним разделом `prompt`, показанное уже отсеяно своим правилом;
    // первая идея строки уже идёт подсказкой-идеей — строка ждёт следующего запроса (её показ
    // не отмечается)
    if let Some(q) = &queue_line {
        let queue: Vec<&Cand> = std::iter::once(&q.cand)
            .filter(|c| health.alive[c.target])
            .filter(|c| dup.insert(c.tref))
            .collect();
        chosen.push((None, queue));
    }
    // идеи дайджеста — не раздел `sections`: свой отбор уже сделан ([`digest_ideas`])
    let ideas: Vec<&Cand> = idea_cands
        .iter()
        .filter(|c| health.alive[c.target])
        .filter(|c| dup.insert(c.tref))
        .collect();
    // Rules и правила проекта дайджеста и пакета восстановления — резерв сверх бюджета (M6 §8;
    // M9.1, правила проекта §6.3); с `rules_in_budget` — в бюджете (M7.6 §9.3 п. 2)
    let rules_in_budget = req.rules_in_budget == Some(true);
    let rules_reserved =
        matches!(req.event, Event::SessionStart | Event::Recovery) && !rules_in_budget;
    let rules_short = std::mem::take(&mut lines.rules_short);
    // непоказанные — по разделам [`RULE_SECTIONS`]
    let rules_hidden = [lines.rules_hidden, lines.project_rules_hidden];
    // пакет разбора идей: длина очереди и собранные идеи — для строки «показано k из N»
    let review_total = lines.ideas_queue;
    let review_picked = if req.event == Event::IdeaReview {
        chosen.iter().map(|(_, c)| c.len()).sum()
    } else {
        0
    };
    let (mut packed, mut picked) = arrange(recovery, rules_reserved, lines, ideas, chosen);
    // строка очереди, снятая пределом вывода канала, — с адресом очереди, а не общим «строк:
    // 1 (memory_recall)» (ревью задачи 14, M2)
    let is_queue = |c: &Cand| queue_line.as_ref().is_some_and(|q| q.is(c));
    if let Some(si) = picked.iter().position(|p| p.iter().any(|c| is_queue(c))) {
        packed[si].omit = Some((OMIT_REVIEW_QUEUE.0.into(), OMIT_REVIEW_QUEUE.1.into()));
    }
    if !code_section.is_empty() {
        // раздел `### Код` — после `### Файлы`; строки карты не подсказки записей (без учёта)
        packed.push(Section::new(Some(SECTION_CODE.to_string()), code_section));
        picked.push(Vec::new());
    }
    // упаковка разделов суммами — против `budget_cap` (M6 §4.2); резерв Rules — вне бюджета,
    // его размер — отдельным полем `rules_tokens` (§17 п. 3)
    // предел канала хука (ревью 8a, C1): Rules — первыми, остальное — в остатке
    let limit = output_limit(&req, origin.is_some());
    let pack = if rules_in_budget {
        pack_rules_in_budget
    } else {
        pack_limited
    };
    let cap = zam_store::budget_cap(budget);
    // пакет субагенту (M8.8 §5): строка порядка работы — последней; место под неё — из бюджета и
    // предела канала заранее, если она не дороже половины каждого (иначе — только если влезет)
    let brief_tail = (req.event == Event::Brief).then(|| format!("\n{BRIEF_HANDOFF_LINE}\n"));
    let (pack_cap, pack_limit) = match &brief_tail {
        Some(t) if count_tokens(t) * 2 <= cap && limit.is_none_or(|l| l.size(t) * 2 <= l.max) => (
            cap - count_tokens(t),
            limit.map(|l| OutputLimit {
                unit: l.unit,
                max: l.max - l.size(t),
            }),
        ),
        _ => (cap, limit),
    };
    let (text, taken) = pack(
        &mut packed,
        &mut picked,
        &rules_short,
        rules_hidden,
        pack_cap,
        pack_limit,
    );
    let text = match &brief_tail {
        Some(t) => {
            let next = if text.is_empty() {
                t.trim_start().to_string()
            } else {
                format!("{}\n{t}", text.trim_end_matches('\n'))
            };
            if count_tokens(&next) <= cap && limit.is_none_or(|l| l.fits(&next)) {
                next
            } else {
                text
            }
        }
        None => text,
    };
    // размеры резервов: `### Правила` и `### Правила проекта` — каждый своим полем (§6.4)
    let rules_tokens = rules_reserved_tokens(&packed, 0);
    let project_rules_tokens = rules_reserved_tokens(&packed, 1);
    let shown_now: Vec<&Cand> = taken
        .iter()
        .filter_map(|&(si, bi)| picked.get(si).and_then(|p| p.get(bi)).copied())
        .collect();
    let mut text = text;
    if review_picked > 0 {
        let shown = shown_now
            .iter()
            .filter(|c| c.reason == REASON_IDEA_REVIEW)
            .count();
        let tail = review_shown_line(
            shown,
            review_picked,
            review_total,
            limit.is_some(),
            !text.is_empty(),
        );
        // под пределом вывода клиента (ревью задачи 4, раунд 2) — только если строка в него
        // помещается: предел важнее справочной строки
        let next = format!("{text}{tail}");
        if limit.is_none_or(|l| l.fits(&next)) {
            text = next;
        }
    }
    // справка препроцессинга (выбор модели или страховка поиском) — вместо подсказок; справки
    // нет, модель не ответила — подсказки и строка «недоступен»
    let mut shown_now = shown_now;
    let mut rules_tokens = rules_tokens;
    let mut project_rules_tokens = project_rules_tokens;
    if let Some(brief) = deep_out.as_ref().and_then(|d| d.text.as_ref()) {
        text = brief.clone();
        shown_now = deep_out.iter().flat_map(|d| d.cands.iter()).collect();
        rules_tokens = 0;
        project_rules_tokens = 0;
        // срок обычного сбора к справке не относится
        deadline.expired = false;
    } else if let Some(line) = &down_line {
        text = if text.is_empty() {
            format!("{line}\n")
        } else {
            format!("{line}\n{text}")
        };
    }
    // контрольная группа (M6 §12): ничего не выдано — ни текста, ни отметок показа
    let (text, rules_tokens, project_rules_tokens, shown_now) = if holdout {
        (String::new(), 0, 0, Vec::new())
    } else {
        (text, rules_tokens, project_rules_tokens, shown_now)
    };
    // резервы — доли итогового текста (§6.4): точный токенизатор не аддитивен, счёт склейки
    // разделов бывает меньше суммы счётов частей; поле ответа и событие учёта — одно число
    let all_tokens = count_tokens(&text);
    let rules_tokens = rules_tokens.min(all_tokens);
    let project_rules_tokens = project_rules_tokens.min(all_tokens - rules_tokens);
    let collect_ms = ms(t0);

    // показ по факту доставки (M8.10 §4.2): отметки — токеном `defer_seen`, а не при выдаче; без
    // сессии подтверждать некому — учёт при выдаче, как раньше
    let defer = req.event == Event::PostTool && req.defer == Some(true) && session.is_some();
    let mut defer_seen: Option<String> = None;
    // учёт показа — если полный срок ещё не вышел; иначе собранное отдаётся без учёта
    let rt = Instant::now();
    let record_ms = if req.record == Some(false) || !acc.records() {
        None
    } else if rt < total_deadline {
        // выданное сессии по событию (§9.5): пустой ответ — не выдача; вызов из MCP учитывает
        // сам инструмент событием `mcp` (M6 §7.1) — без двойного счёта
        // Rules — отдельной строкой учёта `rules` (M6 §8, §17 п. 3), правила проекта — строкой
        // `project_rules` (M9.1, правила проекта §6.4), событие — без обоих резервов: строки
        // складываются без двойного счёта
        let mut tokens: Vec<TokenCount> = Vec::new();
        if holdout {
            // учёт контрольной группы: вызов события, выдано 0
            tokens.push(TokenCount {
                event: token_event(req.event, recovery).into(),
                calls: 1,
                tokens: 0,
                reread_calls: 0,
            });
        } else if !text.is_empty() && origin.is_none() {
            let all = all_tokens as u64;
            let rules = rules_tokens as u64;
            let project_rules = project_rules_tokens as u64;
            tokens.push(TokenCount {
                event: token_event(req.event, recovery).into(),
                calls: 1,
                tokens: all - rules - project_rules,
                reread_calls: 0,
            });
            if rules > 0 {
                tokens.push(TokenCount {
                    event: RULES_TOKEN_EVENT.into(),
                    calls: 1,
                    tokens: rules,
                    reread_calls: 0,
                });
            }
            if project_rules > 0 {
                tokens.push(TokenCount {
                    event: PROJECT_RULES_TOKEN_EVENT.into(),
                    calls: 1,
                    tokens: project_rules,
                    reread_calls: 0,
                });
            }
        }
        // показ очереди разбора дайджеста — длина очереди его раздела (M7.1 §4.5 п. 1)
        let digest_queue = (req.event == Event::SessionStart).then_some(review_total);
        let mut seen = seen_items(&targets, &shown_now, queue_line.as_ref(), digest_queue);
        // строка внутренних работ вошла в ответ — отметка показа: раз за сессию (M7.3 §6.3 п. 5)
        if let Some((line, first)) = &works_mark
            && text.contains(line.as_str())
        {
            seen.push(SeenItem {
                key: SeenKey {
                    owner_id: user,
                    target: SeenTarget::Ref(TargetRef {
                        kind: TargetKind::Entry,
                        id: *first,
                    }),
                    part: zam_store::works::WORKS_LINE_PART.to_string(),
                },
                // ревизия не используется — важен факт показа
                rev: 1,
            });
        }
        // строка «препроцессинг недоступен» показана — раз за сессию (M8.4 §6)
        if let Some(line) = &down_line
            && text.contains(line.as_str())
        {
            seen.push(deep::down_seen(user));
        }
        // справка выдана — и листы её фрагментов (как у поиска `mode=chunks`)
        if let Some(d) = &deep_out
            && d.text.is_some()
            && !holdout
        {
            seen.extend(d.seen.iter().cloned());
        }
        // `defer`: касание и выданные токены — сейчас, отметки и `usage` — по подтверждению
        let shown_rec: &[&Cand] = if defer { &[] } else { &shown_now };
        if defer {
            if let Some(s) = &session
                && !seen.is_empty()
                && !holdout
            {
                let marks: Vec<(SeenKey, i64)> =
                    seen.iter().map(|i| (i.key.clone(), i.rev)).collect();
                defer_seen = Some(defer_ack::encode(&s.touch.id, &marks));
            }
            seen.clear();
        }
        record(
            session.as_ref(),
            &targets,
            user,
            req.event,
            shown_rec,
            &seen,
            &tokens,
        )
        .await;
        Some(ms(rt))
    } else {
        deadline.expired = true;
        None
    };

    let mut warnings = std::mem::take(&mut health.warnings);
    if deadline.expired {
        warnings.push(WARN_RECALL_TIMEOUT.into());
    }
    if let Some(w) = deep_out.as_ref().and_then(|d| d.warning.clone()) {
        warnings.push(w);
    }
    dedup_keep_order(&mut warnings);
    let items: Vec<Value> = shown_now
        .iter()
        .map(|c| {
            let mut o = json!({
                "id": c.reference,
                "kind": c.kind,
                "title": c.title,
                "certainty": c.certainty,
                "reason": c.reason,
            });
            // Ревизия именно показанной задачи. Повторное чтение после сборки
            // текста могло бы уже вернуть версию следующей правки.
            if !acc.records()
                && c.reason == "search"
                && let Some(s) = evidence.get(&c.reference)
            {
                o["evidence"] = s.clone();
            }
            if c.reason == REASON_TASK && c.rev > 0 {
                o["rev"] = json!(c.rev);
            }
            if let Some(d) = c.age_days {
                o["age_days"] = json!(d);
            }
            o
        })
        .collect();
    let mut out = json!({
        "text": text,
        "items": items,
        "tokens": all_tokens,
        "rules_tokens": rules_tokens,
        "project_rules_tokens": project_rules_tokens,
        "timings": {
            "collect_ms": collect_ms,
            "record_ms": record_ms,
            "total_ms": ms(t0),
        },
        "warnings": warnings,
    });
    if let Some(d) = &deep_out {
        out["preprocess"] = d.to_json();
    }
    // версии блока инструкции (M8.7 §4.5): `session_start` и `recovery`
    if let Some(b) = block {
        out["agent_block"] = b.to_json();
    }
    if req.event == Event::SessionStart {
        // R5: настройки типов подсказок пользователя (`hooks.<тип>`, задача 13)
        out["hooks"] = hooks.to_json();
        // M8.4 §3: препроцессинг пользователя для хука `prompt` (кэш `hooks.json`)
        out["hooks"]["preprocess"] = deep::hooks_json(&st, user, &flags).await;
        // M9.1 §5.1, §6.1: режимы проекта посредника памяти — в регистрацию сессии (решение тела
        // проверено выше); сбой чтения — поля нет
        if let Some(g) = req
            .solution
            .as_deref()
            .and_then(|g| g.trim().parse::<zam_core::SolutionGuid>().ok())
            && let Some(v) = super::proxy_settings::hooks_json(&st, &g).await
        {
            out["hooks"]["proxy"] = v;
        }
        // режим идей владельца базы решения (M7.6 §9.3 п. 6): уже прочитан — тот же, иначе
        // одним чтением (своё решение — без чтения)
        let mode = if ideas_on || plan_on {
            mode
        } else {
            solution_ideas_mode(&st, &targets, user, &flags).await
        };
        out["ideas"] = json!({ "mode": mode.as_str() });
    }
    if holdout {
        out["holdout"] = json!(true);
    }
    if let Some(t) = defer_seen {
        out["defer_seen"] = json!(t);
    }
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(title: &str) -> Cand {
        Cand {
            target: 0,
            tref: TargetRef {
                kind: TargetKind::Entry,
                id: Id::new(),
            },
            rev: 1,
            reference: "k:x".into(),
            kind: "task",
            title: title.into(),
            certainty: None,
            reason: "task",
            block: format!("ZeroAIMemory: {title}"),
            age_days: None,
        }
    }

    #[test]
    fn team_block_shadow_prefers_project_only_for_identical_content() {
        let pair = |team_body: &str| {
            let mut project = cand("дубль");
            project.target = 0;
            project.reference = "i:project".into();
            project.kind = "decision";
            project.block = "ZeroAIMemory: дубль i:project\n  Одинаковый текст.".into();
            let mut team = cand("дубль");
            team.target = 1;
            team.reference = "i:team".into();
            team.kind = "decision";
            team.block = format!("ZeroAIMemory: дубль i:team\n  {team_body}");
            vec![(None, vec![project, team])]
        };
        let level = |c: &Cand| if c.target == 0 { 1 } else { 2 };
        let team = |c: &Cand| c.target == 1;

        let mut sections = pair("Одинаковый текст.");
        shadow_team_blocks(&mut sections, &level, &team);
        let refs: Vec<&str> = sections[0].1.iter().map(|c| c.reference.as_str()).collect();
        assert_eq!(refs, ["i:project"]);

        let mut sections = pair("Другой текст команды.");
        shadow_team_blocks(&mut sections, &level, &team);
        assert_eq!(sections[0].1.len(), 2);
    }

    /// Ревью задачи 9: в пакете восстановления без раздела после трёх первых уведомления и
    /// открытые вопросы выводятся в конце, а не теряются.
    #[test]
    fn recovery_notices_kept_without_later_section() {
        let t = cand("задача");
        let chosen = vec![
            (Some(SECTION_TASKS), vec![&t]),
            (Some(SECTION_ANSWERS), Vec::new()),
        ];
        let notices = vec!["ZeroAIMemory: уведомление".to_string()];
        let lines = Lines {
            notices,
            open_line: Some("1 открытых: «в»".into()),
            ..Lines::default()
        };
        let (packed, picked) = arrange(true, true, lines, Vec::new(), chosen);
        assert_eq!(packed.len(), picked.len());
        let titles: Vec<Option<&str>> = packed.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(
            titles,
            [
                Some(SECTION_TASKS),
                Some(SECTION_ANSWERS),
                None,
                Some(SECTION_OPEN_QUESTIONS)
            ]
        );
        assert_eq!(packed[2].blocks, ["ZeroAIMemory: уведомление"]);
        assert!(picked[2].is_empty() && picked[3].is_empty());
        // обычный дайджест: уведомления первыми, вопросы — после ответов
        let chosen = vec![
            (Some(SECTION_TASKS), vec![&t]),
            (Some(SECTION_ANSWERS), Vec::new()),
            (Some(SECTION_RULES), Vec::new()),
        ];
        let lines = Lines {
            notices: vec!["n".into()],
            open_line: Some("q".into()),
            // адрес снятой строки — со строкой, не по её префиксу (ревью 8a, круг 3)
            after_rules: vec![
                ("Словарь".to_string(), OMIT_GLOSSARY),
                (
                    "Проверенные команды: a (проверено 2026-10-28)".into(),
                    OMIT_VERIFIED,
                ),
            ],
            ..Lines::default()
        };
        let (packed, _) = arrange(false, true, lines, Vec::new(), chosen);
        // раздел Rules — резерв сверх бюджета (M6 §8), прочие — в бюджете
        let reserved: Vec<bool> = packed.iter().map(|s| s.reserved).collect();
        assert_eq!(reserved, [false, false, false, false, true, false, false]);
        let omit = |k: usize| packed[k].omit.clone();
        let own = |o: Omit| Some((o.0.to_string(), o.1.to_string()));
        assert_eq!(omit(5), own(OMIT_GLOSSARY));
        assert_eq!(omit(6), own(OMIT_VERIFIED));
        let blocks: Vec<&str> = packed
            .iter()
            .flat_map(|s| s.blocks.iter().map(String::as_str))
            .collect();
        assert_eq!(
            blocks,
            [
                "n",
                "ZeroAIMemory: задача",
                "q",
                "Словарь",
                "Проверенные команды: a (проверено 2026-10-28)"
            ]
        );
    }

    /// M6.6 §4.1 (замечание 27): ловушки решения — первыми, одно место из `entries` — самой
    /// новой Knowledge (`sol[..n-1] ++ kn[..1] ++ sol[n-1..] ++ kn[1..]`); у решения меньше
    /// `n − 1` ловушек — места занимает Knowledge; первое место — всегда решения, если у него
    /// есть ловушки (и при `entries = 1`).
    #[test]
    fn trap_order_solution_first_knowledge_slot() {
        let s = |n: usize| (0..n).map(|k| format!("s{k}")).collect::<Vec<_>>();
        let kn = |n: usize| (0..n).map(|k| format!("k{k}")).collect::<Vec<_>>();
        assert_eq!(
            trap_order(s(5), kn(6), 5)[..5],
            ["s0", "s1", "s2", "s3", "k0"]
        );
        assert_eq!(
            trap_order(s(5), kn(2), 5),
            ["s0", "s1", "s2", "s3", "k0", "s4", "k1"]
        );
        assert_eq!(
            trap_order(s(2), kn(4), 5),
            ["s0", "s1", "k0", "k1", "k2", "k3"]
        );
        assert_eq!(trap_order(s(0), kn(3), 5), ["k0", "k1", "k2"]);
        assert_eq!(trap_order(s(6), kn(0), 5), s(6));
        // мини-дайджест `brief` — 3 места
        assert_eq!(trap_order(s(5), kn(2), 3)[..3], ["s0", "s1", "k0"]);
        assert_eq!(trap_order(s(2), kn(2), 1), ["s0", "k0", "s1", "k1"]);
        assert_eq!(DIGEST_KNOWLEDGE_TRAPS, 1);
    }

    /// M6.6 §4.2: строка открытых задач — число и заголовки (секреты замаскированы, длинный —
    /// до 80 символов с «…»); без заголовков (все открытые захвачены) — только число.
    #[test]
    fn open_tasks_text_format() {
        // фиктивный ключ AWS — склейкой во время выполнения
        let key = format!("{}{}", "AK", "IAABCDEFGHIJKLMNOP");
        let secret = format!("Ротация ключа {key}");
        let long = "длинный заголовок ".repeat(8);
        let text = open_tasks_text(5, &["Первая", &secret, &long]);
        assert!(
            text.starts_with("Открыто задач: 5 — «Первая», «Ротация ключа "),
            "{text}"
        );
        assert!(
            !text.contains(&key) && text.contains(zam_markdown::SECRET_MARK),
            "{text}"
        );
        let last = text.rsplit_once(", «").unwrap().1;
        let last = last.strip_suffix('»').unwrap();
        assert!(last.ends_with('…') && last.chars().count() <= 80, "{last}");
        assert!(long.starts_with(last.trim_end_matches('…')), "{last}");
        assert_eq!(open_tasks_text(1, &[]), "Открыто задач: 1");
        assert_eq!(OPEN_TASKS_TITLES, 3);
    }

    #[test]
    fn snapshot_keeps_evidence_with_its_warning_under_channel_limit() {
        let task = cand("mandatory-task");
        let lines = Lines {
            snapshot: Some(crate::api::snapshot::Shown {
                title: "### snapshot".into(),
                blocks: vec![
                    "automatic-warning".into(),
                    "first-evidence".into(),
                    "tail".into(),
                ],
                session: "aborted".into(),
            }),
            open_tasks: Some("optional-pointer".repeat(32)),
            ..Lines::default()
        };
        let chosen = vec![
            (Some(SECTION_TASKS), vec![&task]),
            (Some(SECTION_ANSWERS), Vec::new()),
        ];
        let (packed, _) = arrange(false, true, lines, Vec::new(), chosen);
        let (text, _) = pack_sections(&packed, 10_000, &str::len, &|s| s.len() <= 400);
        assert!(text.contains("mandatory-task"), "{text}");
        assert!(text.contains("automatic-warning\nfirst-evidence"), "{text}");
        assert!(!text.contains("optional-pointer"), "{text}");
        let snap = packed
            .iter()
            .find(|s| s.keep_head == Some(KEEP_SNAPSHOT))
            .unwrap();
        let only = std::slice::from_ref(snap);
        for cap in 0..100 {
            let (text, _) = pack_sections(only, cap, &str::len, &|_| true);
            if text.contains("tail") || text.contains("first-evidence") {
                assert!(text.contains("automatic-warning"), "{cap} {text}");
            }
        }
    }

    #[test]
    fn snapshot_under_pressure_preserves_task_and_rule_reference() {
        let rule = rule_node("policy", None, 1000);
        let rc = rule_cand(&rule, "policy", "rules");
        let task = cand("mandatory-task");
        let short = HashMap::from([(
            node_ref(&rule),
            RuleShort {
                rank: 0,
                l0: format!("{}{}", "rule summary ".repeat(21), rc.reference),
                bare: rule_bare_block(&rule, "policy"),
                cut: false,
                l1_tokens: 300,
            },
        )]);
        let assemble = |size| {
            let lines = Lines {
                snapshot: Some(crate::api::snapshot::Shown {
                    title: "### snapshot".into(),
                    blocks: vec!["automatic-warning".into(), "evidence".repeat(size)],
                    session: "aborted".into(),
                }),
                ..Lines::default()
            };
            let chosen = vec![
                (Some(SECTION_TASKS), vec![&task]),
                (Some(SECTION_ANSWERS), Vec::new()),
                (Some(SECTION_RULES), vec![&rc]),
            ];
            let (mut packed, mut picked) = arrange(false, true, lines, Vec::new(), chosen);
            let limit = OutputLimit {
                unit: LimitUnit::Bytes,
                max: 640,
            };
            let (text, _) = pack_limited(
                &mut packed,
                &mut picked,
                &short,
                [0, 0],
                10_000,
                Some(limit),
            );
            assert!(limit.fits(&text), "{text}");
            assert!(text.contains("mandatory-task"), "{text}");
            assert!(text.contains(&rc.reference), "{text}");
            text
        };
        let fits = assemble(36);
        assert!(fits.contains("automatic-warning\nevidence"), "{fits}");
        let too_large = assemble(200);
        assert!(!too_large.contains("automatic-warning"));
        assert!(too_large.contains("rule summary"), "{too_large}");
    }

    /// M6.6 §4.2: строка открытых задач — сразу за задачами (до строки плана), всегда с
    /// заголовком `### Задачи` (ревью задачи 3, M2): вошли строки задач — заголовок один, над
    /// ними; не вошли или их нет — заголовок у строки. Стойкость указателя (снимается раньше
    /// обязательных строк), адрес снятой — `kinds=[task]`; в пакете восстановления — так же.
    #[test]
    fn open_tasks_line_under_tasks_heading() {
        let t = cand("задача");
        let own = |o: Omit| Some((o.0.to_string(), o.1.to_string()));
        let open = "Открыто задач: 2 — «а»";
        let words = |s: &str| s.split_whitespace().count();
        for recovery in [false, true] {
            let chosen = vec![
                (Some(SECTION_TASKS), vec![&t]),
                (Some(SECTION_ANSWERS), Vec::new()),
            ];
            let lines = Lines {
                open_tasks: Some(open.into()),
                plan_line: Some("План".into()),
                ..Lines::default()
            };
            let (packed, picked) = arrange(recovery, true, lines, Vec::new(), chosen);
            let k = packed.iter().position(|s| s.blocks == [open]).unwrap();
            assert_eq!(packed[k - 1].title.as_deref(), Some(SECTION_TASKS));
            assert_eq!(
                packed[k].title.as_deref(),
                Some(SECTION_TASKS),
                "{recovery}"
            );
            assert!(packed[k].keep == KEEP_POINTERS && packed[k].keep < KEEP_MANDATORY);
            assert_eq!(packed[k].omit, own(OMIT_OPEN_TASKS));
            assert!(picked[k].is_empty());
            assert_eq!(packed[k + 1].blocks, ["План"]);
            // строка задачи вошла — заголовок один, строка открытых задач продолжает раздел
            let (text, _) = pack_sections(&packed, 10_000, &words, &|_| true);
            assert_eq!(
                text,
                format!("{SECTION_TASKS}\nZeroAIMemory: задача\n{open}\nПлан\n"),
                "{recovery}"
            );
            // строка задачи не вошла в бюджет, строка открытых задач вошла — заголовок у неё
            let mut big = packed.clone();
            big[k - 1].blocks = vec!["задача ".repeat(50)];
            let (text, _) = pack_sections(&big, 10, &words, &|_| true);
            assert_eq!(
                text,
                format!("{SECTION_TASKS}\n{open}\nПлан\n"),
                "{recovery}"
            );
        }
        let chosen = vec![(Some(SECTION_TASKS), Vec::new())];
        let lines = Lines {
            open_tasks: Some(open.into()),
            ..Lines::default()
        };
        let (packed, _) = arrange(false, true, lines, Vec::new(), chosen);
        let k = packed.iter().position(|s| s.blocks == [open]).unwrap();
        assert_eq!(packed[k].title.as_deref(), Some(SECTION_TASKS));
        let (text, _) = pack_sections(&packed, 10_000, &count_tokens, &|_| true);
        assert_eq!(text, format!("{SECTION_TASKS}\n{open}\n"));
    }

    /// Ревью задачи 3, M4: маска — до обрезки. Ключ, который обрезка разрезала бы на границе,
    /// маска уже не узнала бы, и его начало ушло бы в дайджест; с маской сначала — только метка.
    #[test]
    fn masked_clip_hides_key_cut_at_boundary() {
        // фиктивный ключ AWS — склейкой во время выполнения
        let key = format!("{}{}", "AK", "IAABCDEFGHIJKLMNOP");
        let s = format!("{} {key}", "з".repeat(185));
        // прежний порядок «обрезка, затем маска» оставлял начало ключа
        let old = zam_markdown::mask_text(&clip(&s, TASK_LINE_TEXT_CHARS));
        assert!(old.contains(&key[..8]), "{old}");
        let out = masked_clip(&s, TASK_LINE_TEXT_CHARS);
        assert!(!out.contains(&key[..4]), "{out}");
        assert!(out.contains(zam_markdown::SECRET_MARK), "{out}");
        assert!(out.chars().count() <= TASK_LINE_TEXT_CHARS, "{out}");
        // без секрета — та же обрезка, что у `clip`
        let plain = "слово ".repeat(60);
        assert_eq!(masked_clip(&plain, 80), clip(&plain, 80));
    }

    /// Повторное ревью 8a, I-b: вторая фраза L0 не теряется молча — первая кончается «…».
    #[test]
    fn rule_l0_phrase_marks_dropped_second_sentence() {
        assert_eq!(rule_l0_phrase("A. Исключение: B.", 40), "A…");
        assert_eq!(rule_l0_phrase("Одна фраза.", 40), "Одна фраза.");
        assert_eq!(rule_l0_phrase("Без точки", 40), "Без точки");
        // первая фраза на «…» — одна пометка, не «……» (ревью 8a, круг 3)
        assert_eq!(
            rule_l0_phrase("Сначала так… Потом иначе.", 40),
            "Сначала так…"
        );
        assert_eq!(rule_l0_phrase("Так.… Иначе.", 40), "Так…");
        let long = "слово ".repeat(80);
        let out = rule_l0_phrase(&long, 10);
        assert!(out.ends_with('…') && count_tokens(&out) <= 10, "{out}");
    }

    /// Задача 8c: абзац — одной строкой; списки, цитаты, таблицы, заголовки, жёсткий перенос и
    /// блок кода — как есть; пустые строки опускаются.
    #[test]
    fn unwrap_lines_joins_paragraphs_only() {
        let text = "# Заголовок\n\nПервая строка\nвторая строка.\n\n- пункт один\n  продолжение\n- пункт \
                    два\n1. нумерованный\n> цитата\n| a | b |\n| c | d |\nжёсткий  \nперенос\n\n```\nкод\n\
                    строка\n```\nхвост\nабзаца";
        assert_eq!(
            unwrap_lines(text),
            "# Заголовок\nПервая строка вторая строка.\n- пункт один продолжение\n- пункт два\n\
             1. нумерованный\n> цитата\n| a | b |\n| c | d |\nжёсткий\nперенос\n```\nкод\nстрока\n```\n\
             хвост абзаца"
        );
    }

    /// Задача 8c: заголовок опускается, только если все его слова есть в пути правила.
    #[test]
    fn rule_l1_drops_heading_repeating_path() {
        assert!(heading_repeats("# Secrets", "security/secrets"));
        assert!(heading_repeats("# Code review", "process/code-review"));
        assert!(!heading_repeats("# Миграции базы", "backend/migrations"));
        assert!(!heading_repeats("Secrets", "security/secrets"));
        assert!(!heading_repeats("## Secrets", "security/secrets"));
        let (t, cut) = rule_l1(
            "---\nl0: x\n---\n# Secrets\n\nSecrets never go\ninto logs.\n",
            "security/secrets",
        );
        assert_eq!((t.as_str(), cut), ("Secrets never go into logs.", false));
        let (t, _) = rule_l1(
            "# Миграции базы\n\nТолько\nдобавляют.\n",
            "backend/migrations",
        );
        assert_eq!(t, "# Миграции базы\nТолько добавляют.");
        // правило из одного заголовка, повторяющего путь, остаётся с заголовком (ревью 8c, п. 9)
        assert_eq!(rule_l1("# Tests\n", "process/tests").0, "# Tests");
        assert_eq!(rule_l1("# Tests\n\n\n", "process/tests").0, "# Tests");
        // буквы любых письменностей и цифры — слова; пунктуация — разделитель
        assert!(heading_repeats("# 日本 2", "docs/日本-2"));
        assert!(heading_repeats("# V2 API", "backend/api_v2"));
        assert!(!heading_repeats("# 日本 3", "docs/日本-2"));
        assert!(!heading_repeats("# ", "docs/x"));
    }

    /// Ревью 8c, п. 8 и 10: setext и разделители, `~~~`, отступ 4 пробела, `\` в конце строки,
    /// нумерация `1)` — отдельными строками; маскировка секрета и склейка вместе.
    #[test]
    fn unwrap_lines_block_edges() {
        assert_eq!(
            unwrap_lines("Заголовок\n=========\nтекст\nдалее\n\nВторой\n---\nабзац"),
            "Заголовок\n=========\nтекст далее\nВторой\n---\nабзац"
        );
        assert_eq!(unwrap_lines("а\n***\nб\n_ _ _\nв"), "а\n***\nб\n_ _ _\nв");
        assert_eq!(
            unwrap_lines("до\n~~~\nкод\n  строка\n~~~\nпосле\nхвост"),
            "до\n~~~\nкод\n  строка\n~~~\nпосле хвост"
        );
        assert_eq!(
            unwrap_lines("абзац\n    код с отступом"),
            "абзац\n    код с отступом"
        );
        assert_eq!(
            unwrap_lines("строка\\\nперенос\nдальше"),
            "строка\\\nперенос дальше"
        );
        assert_eq!(
            unwrap_lines("1) первое\nвторое\n2) третье"),
            "1) первое второе\n2) третье"
        );
        // ключ AWS маскируется, переносы склеиваются (порядок `rule_l1`: маска, затем склейка)
        let key = format!("{}{}", "AKIA", "ABCDEFGHIJKLMNOP");
        let (t, _) = rule_l1(&format!("Ключ {key}\nне хранить.\n"), "security/keys");
        assert!(!t.contains(&key) && !t.contains('\n'), "{t}");
        assert!(t.ends_with("не хранить."), "{t}");
    }

    /// Заметка-правило для тестов урезания: путь, надёжность, время создания (секунды).
    fn rule_node(path: &str, certainty: Option<Certainty>, created: i64) -> zam_store::Node {
        let ts = jiff::Timestamp::from_second(created).unwrap();
        zam_store::Node {
            id: Id::new(),
            space_id: Id::new(),
            parent_id: None,
            kind: NodeKind::Note,
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            path: path.to_string(),
            current_rev: 1,
            content_hash: None,
            frontmatter: None,
            l0: Some("Первая фраза правила. Вторая фраза.".into()),
            l0_source: None,
            index_state: "indexed".into(),
            created_at: ts,
            updated_at: ts,
            deleted_at: None,
            has_children: false,
            certainty,
            verified_at: None,
        }
    }

    fn node_ref(n: &zam_store::Node) -> TargetRef {
        TargetRef {
            kind: TargetKind::Node,
            id: n.id,
        }
    }

    /// Подсказка раздела правил: строка `<путь> [надёжность] n:<id>` и длинный текст под ней.
    fn rule_cand(n: &zam_store::Node, path: &str, reason: &'static str) -> Cand {
        let certainty = certainty_str(n.certainty);
        let reference = format!("n:{}", n.id);
        let mut block = rule_head(path, certainty.as_deref(), &reference);
        block.push_str("\n  ");
        block.push_str(&"Текст правила с подробностями и примерами. ".repeat(6));
        Cand {
            target: 0,
            tref: node_ref(n),
            rev: 1,
            reference,
            kind: "note",
            title: n.path.clone(),
            certainty,
            reason,
            block,
            age_days: None,
        }
    }

    /// M9.1, правила проекта §6.1: строки после правил (словарь, строка и мини-карта кода) — за
    /// последним из разделов правил: с разделом правил проекта — за ним, без него — за
    /// `### Правила`, как прежде; пустой раздел правил проекта текста не меняет. Раздел правил
    /// проекта — резерв со строкой пояснения в заголовке и своей строкой о непоказанных.
    #[test]
    fn arrange_after_rules_lines_follow_last_rules_section() {
        let r = cand("правило");
        let pr = cand("правило проекта");
        let lines = |hidden: usize| Lines {
            after_rules: vec![("Словарь: 3 термина".to_string(), OMIT_GLOSSARY)],
            code_line: Some("Карта кода: 3 символа".into()),
            code_map: vec!["sym::a".into()],
            project_rules_hidden: hidden,
            ..Lines::default()
        };
        let head = project_rules_head();
        let titles =
            |p: &[Section]| -> Vec<Option<String>> { p.iter().map(|s| s.title.clone()).collect() };
        let text = |p: &[Section]| pack_sections(p, 10_000, &count_tokens, &|_| true).0;
        // с разделом правил проекта: строки после правил — за ним
        let chosen = vec![
            (Some(SECTION_RULES), vec![&r]),
            (Some(SECTION_PROJECT_RULES), vec![&pr]),
            (Some(SECTION_SOLUTION), Vec::new()),
        ];
        let (packed, picked) = arrange(false, true, lines(2), Vec::new(), chosen);
        assert_eq!(packed.len(), picked.len());
        assert_eq!(
            titles(&packed),
            [
                None,
                Some(SECTION_RULES.to_string()),
                Some(head.clone()),
                None,
                None,
                Some(SECTION_CODE_MAP.to_string()),
                Some(SECTION_SOLUTION.to_string()),
            ]
        );
        let reserved: Vec<bool> = packed.iter().map(|s| s.reserved).collect();
        assert_eq!(reserved, [false, true, true, false, true, false, false]);
        assert_eq!(
            packed[2].blocks,
            [pr.block.clone(), project_rules_hidden_line(2)]
        );
        let t = text(&packed);
        let at = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s}: {t}"));
        assert!(
            at(&format!("{SECTION_PROJECT_RULES}\n{PROJECT_RULES_NOTE}\n"))
                > at("ZeroAIMemory: правило\n")
        );
        assert!(at("Словарь: 3 термина") > at("ZeroAIMemory: не показано — правил проекта: 2"));
        assert!(at("Карта кода: 3 символа") > at("Словарь: 3 термина"));
        assert!(at("sym::a") > at("Карта кода: 3 символа"));
        // без раздела правил проекта — как прежде: строки после правил — за `### Правила`
        let chosen = vec![
            (Some(SECTION_RULES), vec![&r]),
            (Some(SECTION_SOLUTION), Vec::new()),
        ];
        let (old, _) = arrange(false, true, lines(0), Vec::new(), chosen);
        assert_eq!(
            titles(&old),
            [
                None,
                Some(SECTION_RULES.to_string()),
                None,
                None,
                Some(SECTION_CODE_MAP.to_string()),
                Some(SECTION_SOLUTION.to_string()),
            ]
        );
        let old_text = text(&old);
        assert!(!old_text.contains(SECTION_PROJECT_RULES), "{old_text}");
        assert!(
            old_text.find("Словарь").unwrap() > old_text.find("ZeroAIMemory: правило").unwrap()
        );
        // пустой раздел правил проекта (пакет `brief` без правил проекта) текста не меняет
        let chosen = vec![
            (Some(SECTION_RULES), vec![&r]),
            (Some(SECTION_PROJECT_RULES), Vec::new()),
            (Some(SECTION_SOLUTION), Vec::new()),
        ];
        let (empty, _) = arrange(false, true, lines(0), Vec::new(), chosen);
        assert_eq!(text(&empty), old_text);
    }

    /// M9.1, правила проекта §6.3 (решение автора §16 п. 3): приоритет двух разделов — общий
    /// ([`joint_ranks`]): `axiom` правила проекта, созданного позже, урезается и снимается после
    /// `hypothesis` общего правила, хотя каждое — первое в своём разделе; снятое считает строка
    /// своего раздела.
    #[test]
    fn rules_fit_joint_order() {
        let general = rule_node("стиль", Some(Certainty::Hypothesis), 1_000);
        let project = rule_node("rules/слои", Some(Certainty::Axiom), 2_000);
        let rc = rule_cand(&general, "стиль", "rules");
        let pc = rule_cand(&project, "слои", REASON_PROJECT_RULES);
        let mut short: HashMap<TargetRef, RuleShort> = HashMap::new();
        for (n, path) in [(&general, "стиль"), (&project, "слои")] {
            // ранг внутри своего раздела — первый у каждого
            short.insert(
                node_ref(n),
                RuleShort {
                    rank: 0,
                    l0: rule_l0_block(n, path),
                    bare: rule_bare_block(n, path),
                    cut: false,
                    l1_tokens: 60,
                },
            );
        }
        joint_ranks(&mut short, [&general, &project]);
        assert_eq!(short[&node_ref(&project)].rank, 0);
        assert_eq!(short[&node_ref(&general)].rank, 1);
        // строка правила проекта — путь без `rules/`
        assert!(
            short[&node_ref(&project)]
                .bare
                .starts_with("слои … [ax] n:")
        );
        let chosen = vec![
            (Some(SECTION_RULES), vec![&rc]),
            (Some(SECTION_PROJECT_RULES), vec![&pc]),
        ];
        let (mut packed, mut picked) = arrange(false, true, Lines::default(), Vec::new(), chosen);
        let ri = packed
            .iter()
            .position(|s| s.title.as_deref() == Some(SECTION_RULES))
            .unwrap();
        let pi = packed
            .iter()
            .position(|s| rule_section_of(s.title.as_deref()) == Some(1))
            .unwrap();
        assert_eq!(rules_reserved_all(&packed), [ri, pi]);
        let mut fit = RulesFit::of(&packed, &picked, &short, [0, 0]).expect("разделы правил");
        assert_eq!(fit.parts.len(), 2);
        // сокращение до пути — сначала у общего правила (конец общего приоритета)
        assert!(fit.strip(&short));
        fit.apply(&mut packed, &mut picked);
        assert_eq!(packed[ri].blocks[0], short[&node_ref(&general)].bare);
        assert_eq!(packed[ri].blocks[1], RULES_SHORT_NOTE);
        assert_eq!(packed[pi].blocks, std::slice::from_ref(&pc.block));
        // снятие — тоже сначала общее правило: строка о непоказанных — в его разделе
        assert!(fit.drop_last());
        fit.apply(&mut packed, &mut picked);
        assert_eq!(packed[ri].blocks, [rules_hidden_line(1)]);
        assert!(picked[ri].is_empty());
        assert_eq!(packed[pi].blocks, std::slice::from_ref(&pc.block));
        assert_eq!(picked[pi].len(), 1);
        // затем — правило проекта, строкой своего раздела
        assert!(fit.drop_last());
        fit.apply(&mut packed, &mut picked);
        assert_eq!(packed[pi].blocks, [project_rules_hidden_line(1)]);
        assert!(picked[pi].is_empty());
        assert!(!fit.drop_last());
    }

    /// M9.1, правила проекта §6.1, §6.2, §6.4: строки и подписи раздела правил проекта.
    #[test]
    fn project_rules_hidden_line_text() {
        assert_eq!(
            project_rules_hidden_line(2),
            "ZeroAIMemory: не показано — правил проекта: 2 (memory_tree solution:/rules)"
        );
        assert_eq!(
            rules_hidden_line(2),
            "ZeroAIMemory: не показано — правил: 2 (memory_tree Rules)"
        );
        assert_eq!(SECTION_PROJECT_RULES, "### Правила проекта");
        assert_eq!(
            PROJECT_RULES_NOTE,
            "Уточняют общие правила; при противоречии действует правило проекта."
        );
        assert_eq!(
            project_rules_head(),
            "### Правила проекта\nУточняют общие правила; при противоречии действует правило \
             проекта."
        );
        assert_eq!(PROJECT_RULES_TOKEN_EVENT, "project_rules");
        assert_eq!(REASON_PROJECT_RULES, "project_rules");
        // раздел правил упаковки — по заголовку: Rules, правила проекта (со строкой пояснения)
        assert_eq!(rule_section_of(Some(SECTION_RULES)), Some(0));
        assert_eq!(rule_section_of(Some(&project_rules_head())), Some(1));
        assert_eq!(rule_section_of(Some("### Правила проекта и прочее")), None);
        assert_eq!(rule_section_of(Some(SECTION_SOLUTION)), None);
        assert_eq!(rule_section_of(None), None);
        assert_eq!(project_rule_path("rules/a/b"), "a/b");
        assert_eq!(rules_path("rules/a/b"), "rules/a/b");
    }

    /// Ревью 8c, п. 10: строка правила с надёжностью — `<путь> [th] n:<id>`.
    #[test]
    fn rule_head_with_certainty() {
        assert_eq!(rule_head("a/b", Some("theorem"), "n:1"), "a/b [th] n:1");
        assert_eq!(rule_head("a/b", None, "n:1"), "a/b n:1");
        assert_eq!(
            rule_head("a/b — фраза", Some("axiom"), "n:2"),
            "a/b — фраза [ax] n:2"
        );
    }

    #[test]
    fn task_paths_extracted_and_normalized() {
        let p = task_paths(
            "Поправь `crates/zam-cli/src/main.rs:42:7`, затем (src\\lib.rs) и ./docs/a.md. \
             Не путь: слово, C:\\abs\\x.rs",
        );
        assert_eq!(p, ["crates/zam-cli/src/main.rs", "src/lib.rs", "docs/a.md"]);
    }

    /// Ревью задачи 10 (M-1): точные совпадения пути — раньше совпадений по хвосту.
    #[test]
    fn matched_paths_exact_first() {
        let pr = |p: &str| zam_store::PathRefs {
            path: p.into(),
            hash: None,
            items: Vec::new(),
        };
        // индекс — по алфавиту: хвостовые совпадения «mod.rs» идут раньше точного
        let index = vec![pr("a/mod.rs"), pr("b/mod.rs"), pr("mod.rs"), pr("x/y.rs")];
        let paths = vec!["mod.rs".to_string(), "x/y.rs".to_string()];
        let (exact, tail) = matched_paths(&index, &paths);
        let names = |v: &[&zam_store::PathRefs]| -> Vec<String> {
            v.iter().map(|p| p.path.clone()).collect()
        };
        assert_eq!(names(&exact), ["mod.rs", "x/y.rs"]);
        assert_eq!(names(&tail), ["a/mod.rs", "b/mod.rs"]);
    }

    /// M6.6 §5.1: срок сбора без поля — хук (без MCP, событие хука или поле `code_map`) —
    /// `recall.timeout_ms`, явный вызов — `max(recall.max_timeout_ms, recall.timeout_ms)`; поле
    /// `timeout_ms` важнее всего.
    #[test]
    fn collect_timeout_hook_or_explicit() {
        let mut cfg = crate::config::ServerConfig::default().recall;
        (cfg.timeout_ms, cfg.max_timeout_ms) = (200, 2000);
        let (hook, explicit) = (200, 2000);
        use Event::*;
        // (событие, code_map, MCP, срок)
        let table = [
            (SessionStart, false, false, hook),
            (Prompt, false, false, hook),
            (PostTool, false, false, hook),
            (Recovery, false, false, explicit),
            (Brief, false, false, explicit),
            (IdeaReview, false, false, explicit),
            // хук `subagent-start` (и `session-start`) шлёт `code_map`
            (Brief, true, false, hook),
            (Recovery, true, false, hook),
            (SessionStart, true, false, hook),
            // MCP — всегда явный вызов
            (SessionStart, false, true, explicit),
            (Prompt, false, true, explicit),
            (PostTool, false, true, explicit),
            (Recovery, false, true, explicit),
            (Brief, false, true, explicit),
            (IdeaReview, false, true, explicit),
            (Brief, true, true, explicit),
        ];
        for (event, code_map, mcp, want) in table {
            assert_eq!(
                collect_timeout(None, event, code_map, mcp, &cfg),
                want,
                "{event:?} code_map={code_map} mcp={mcp}"
            );
            assert_eq!(
                collect_timeout(Some(700), event, code_map, mcp, &cfg),
                700,
                "поле важнее: {event:?} code_map={code_map} mcp={mcp}"
            );
        }
        // срок сервера больше предела поля (сетки замера) — явный вызов ждёт его
        cfg.timeout_ms = 60_000;
        assert_eq!(collect_timeout(None, Brief, false, true, &cfg), 60_000);
        assert_eq!(collect_timeout(None, Prompt, false, false, &cfg), 60_000);
    }
}
