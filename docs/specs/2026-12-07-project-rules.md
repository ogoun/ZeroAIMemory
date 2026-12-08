# Правила проекта: каталог `rules/` решения (0.0.36)

Дата: 2026-12-07.

**Основание:**
- слова владельца 2026-12-07: «Правила есть глобальные, а есть у проекта, и я не вижу Rules у проектов чтобы вписывать
  правила им… Надо сделать в текущем релизе. пункт Rules в каждом проекте. Это важное»;
- функция входит в выпуск 0.0.36-m9.1 — решение владельца i:01M98TR09PEWJAN28SK87T6ZR1; идея w:01M98TM33KENC9WFC5SQN8KZK2,
  задача k:01M98TMJTXENTB822B8HE3E29C;
- устройство — вариант А «зарезервированный корневой каталог в пространстве решения» — решение контроллера
  i:01M98VD1HBEX3VKSFF1V79JGT4 (пункты 1–9 решения развёрнуты ниже, не пересмотрены);
- карта кода — `.tmp/m91/project-rules/code-map.md` (вне git);
- ссылки `файл:строка` даны от коммита `7ad90f90` (ветка m9.1); пути без префикса — от `crates/zam-server/src/`.

**Не цели:**
- правила команды над проектами — отложены (i:01M93S5X6YEY19J3ZNGGHMRFQ5);
- новый вид пространства (вариант Б) и правила проекта внутри личного Rules (вариант В);
- автоматический перенос папок с другими именами (`правила/`, `Rules/`, `rules-old/`);
- миграция базы: её нет;
- проверка похожих без записи (`api/similar`): правила проекта в ней сравниваются как заметки решения (§16 п. 9).

---

## 1. Цель и критерии приёмки

**Цель.** У каждого проекта (решения) — свои правила рядом с общими правилами пользователя (Rules):
- человек пишет их в WebUI в пункте «Rules» решения;
- агент получает их в начале каждой сессии этого проекта, как общие правила;
- участники общего решения видят и получают те же правила.

**Критерии приёмки:**

| № | Критерий | Как проверяется |
|---|---|---|
| ПП1 | Заметка `rules/<путь>` решения выдаётся в дайджесте `session_start` и в пакете восстановления разделом `### Правила проекта` сразу после `### Правила`: текст до 200 токенов, сверх бюджета, не вытесняется. Без правил проекта раздела нет | интеграционный тест, живая проверка |
| ПП2 | Токен агента без `rules.agent_write` не меняет правила проекта ни одним маршрутом записи (§5.3): 403 с подсказкой. С флагом — меняет. Человек — владелец и участник `rw` — меняет всегда | интеграционные тесты по каждой точке |
| ПП3 | Участник чужого решения получает правила проекта владельца в дайджесте и видит их в дереве WebUI | интеграционный тест, e2e |
| ПП4 | Раздел `### Решение` не показывает каталог `rules/` | интеграционный тест |
| ПП5 | Подсказка к запросу выдаёт правило проекта с подписью «правило проекта»; ночная проверка считает его подсказываемым | интеграционный и модульный тесты |
| ПП6 | `GET /index/status?only=rules&solution=<GUID>` — блок `project` с числом, L1 и `rules_heavy`; WebUI — плашка «много правил» у Rules решения | интеграционный тест, e2e |
| ПП7 | Агент предлагает правило проекта (REST, MCP, CLI); проверки — в пределах цели; человек принимает, может сменить цель; ночная работа `rules` предлагает правила проекта | интеграционные тесты, e2e |
| ПП8 | Человек переносит правило между общими и проектом одной операцией; занятый путь — 409 `path_taken`; источник — в корзине | интеграционный тест, e2e |
| ПП9 | WebUI: «Rules» — первый пункт каждого решения, «Новое правило», цель кандидата видна и меняется, кнопки «В проект…» и «В общие» | e2e |
| ПП10 | Старые клиенты работают как прежде; корневая папка `rules/` решения после обновления — правила проекта; папки с другими именами не трогаются | интеграционный тест, CHANGELOG |

---

## 2. Как сейчас

**Пространства.** Виды — `rules`, `human`, `knowledge`, `solution` (`zam-store/src/user_db.rs:164-200`). Пространство
решения — плоское дерево узлов, зарезервированных имён нет: `NodePath::parse` (`zam-store/src/paths.rs:29-58`) их не
запрещает. Путь узла хранится в строке (`Node.path`, `zam-store/src/nodes/mod.rs:178`).

**Rules сегодня:**
- одно личное пространство пользователя, его дайджест получает каждая сессия каждого проекта;
- агент пишет в Rules только при серверном флаге `rules.agent_write` (`api/scope.rs:62`): проверка — в
  `check_access` (`api/scope.rs:275-302`), отказ — `RULES_WRITE_DENIED` (`api/scope.rs:143-145`);
- проверка знает только пространство, путь узла не смотрит.

**Дайджест** (`api/recall/mod.rs`):
- раздел `### Правила` (`SECTION_RULES`, :579) собирается в `digest` (:1926-2038) из `personal_space(targets, Rules)`;
- предел числа — `rules_max` (`RULES_MAX = 20` или порог пользователя), предел токенов раздела — `rules_tokens`
  (`UserFlags::rules_max`/`rules_tokens_max`, `api/user_settings.rs:212-221`);
- L1 правила — `rule_l1` (:2992), порядок — `rule_order` (:3116);
- резерв сверх `digest_tokens` — `arrange` (:4101, :4166);
- урезание под предел канала — `RulesFit` (:744-859), `rules_reserved_at` (:864, ищет один раздел),
  `pack_limited` (:926), `pack_rules_in_budget` (:889);
- учёт — `rules_tokens` ответа (:5126, :5308) и событие `session_tokens` `rules` (`RULES_TOKEN_EVENT`, :3208, :5211);
- пакет субагенту — `rules_l0` (:2408), вызов в `brief` (:2481);
- раздел `### Решение` — корни пространства решения (:2040-2070): папка `rules/` попала бы туда.

**Правила проекта сегодня — обычные заметки решения.** Агент с токеном `rw` пишет `solution:/rules/x` как любую
заметку. В решении ZeroAIMemory правила лежат в папке `правила/` (n:01M7GA138XERCTZB79TM3JYQZQ, 3 заметки) и
попадают в дайджест только строкой L0 корня в `### Решение`.

**Кандидаты в Rules** (`api/proposals.rs`, `works/rules.rs`):
- цель всегда одна — личный Rules: `rules::rules_space` (`works/rules.rs:367`);
- путь — `rule_path` (`works/rules.rs:163`), только `rules:` или без префикса;
- проверки `check_free` (:372), `similar_rules` (:515), `overlapping_rules` (:616), `rules_tokens` (:718) — по
  Rules;
- ночная работа `rules` отсекает «специфичное одному проекту» (`INSTRUCTION_RU/EN`, :756-777).

**WebUI:** у решения в дереве — журналы и узлы (`web/src/components/Tree.svelte:643-…`), пункта правил нет.

---

## 3. Термины

- **Общие правила** — заметки личного пространства Rules пользователя; действуют во всех его проектах. Цель `all`.
- **Правила проекта** — живые заметки под корневой папкой `rules` пространства решения. Действуют в сессиях этого
  решения у всех его участников. Цель `project`.
- **Каталог правил проекта** — корневая папка с именем ровно `rules` пространства решения.
- **Путь правила** — путь заметки внутри её каталога правил: у общих — путь в Rules, у правил проекта — путь под
  `rules/` (`архитектура/слои` для узла `rules/архитектура/слои`).
- **Цель правила** — куда пишется правило или кандидат: `all` (личный Rules) или `project` (каталог `rules/`
  решения). Поле API — `scope`.
- **Перенос правила** — одна операция человека: заметка создаётся в другой цели, источник уходит в корзину.

---

## 4. Хранение и адресация (решение контроллера, п. 1)

### 4.1 Каталог
- Каталог — узел-папка с путём `rules` в корне пространства решения. Правила — живые заметки под ним на любой
  глубине (общий предел глубины обхода — 16 уровней от корня пространства, как у Rules).
- Признак одной функцией `zam_core::space::is_project_rules_path(path: &str) -> bool`:
  `path == "rules" || path.starts_with("rules/")`. Её зовут и чтение (дайджест, статус, подсказки), и проверка
  записи — это инвариант безопасности (§14).
- Имя сравнивается побайтно, как пути узлов (`paths.rs:3`): `Rules/`, `правила/`, `rules-old/`, `rules /` —
  обычные папки.
- Заметка (не папка) с путём `rules` — не каталог: правил проекта нет. Создать каталог нельзя, пока человек её не
  переименует (путь занят).
- Каталог создаётся первым правилом: `ensure_ancestors` (`zam-store/src/nodes/write.rs:63`) заводит папку `rules`
  сам. Пустой каталог допустим.

**Новые значения `zam_core::space`** (`crates/zam-core/src/space.rs`):
- `pub const PROJECT_RULES_DIR: &str = "rules";`
- `pub fn is_project_rules_path(path: &str) -> bool`;
- `pub fn project_rule_rel(path: &str) -> Option<&str>` — путь правила: `"rules/a/b"` → `Some("a/b")`, `"rules"` и
  прочие → `None`.

**Новое `zam_store`** (`crates/zam-store/src/nodes/read.rs`):
- `pub async fn project_rule_notes(db: &Db, space_id: Id) -> Result<Vec<Node>, StoreError>`:
  - живая папка `rules` (`get_node_by_path`), затем `list_children(db, space_id, Some(folder.id), 15)`, только заметки;
  - порядок — обход `list_children`;
  - папки нет или по пути `rules` заметка — пустой список.

### 4.2 Адреса
- Узел правила проекта: `solution:/rules/<путь>`, `<GUID>:/rules/<путь>` или `n:<id>`.
- `memory_tree solution:/rules`, `zam tree solution:/rules` — уже работают (`mcp/tools.rs:1407`,
  `crates/zam-cli/src/target.rs:151`).
- **Новое:** `POST /read` (`memory_read`) понимает `solution:/<путь>` — решение из `X-Zam-Solution`. Сейчас
  `api/read.rs:491` передаёт слово `solution` в `space_scope`, и `SpaceRef::parse` (`api/scope.rs:115`) отвечает 404.
  Без заголовка элемент — `not_found`, как прежде.
- Префикс `rules:` по-прежнему означает личный Rules.

### 4.3 Видимость, поиск, экспорт
- Правила проекта — заметки пространства решения: их видят все участники решения (как общий CLAUDE.md репозитория).
- Поиск находит их как заметки решения, когда решение в области; `include_rules` касается только личного Rules
  (`api/search/targets.rs:178`) и не меняется. Векторный индекс — как у заметок решения.
- Уходят с экспортом решения и возвращаются импортом архива (`api/transfer/*`) без изменений формата.

### 4.4 Существующие данные
- Миграции нет.
- Корневая папка `rules/` решения после обновления становится правилами проекта:
  - её заметки попадают в дайджест разделом `### Правила проекта`;
  - агенту без `rules.agent_write` запись в неё закрыта.

  Это пишется в CHANGELOG и в `deploy/README-install.md` («перед обновлением проверьте `memory_tree solution:/rules`»).
- Папки с другими именами не переносятся. В решении ZeroAIMemory папку `правила/` человек переносит сам (WebUI —
  «Переименовать/переместить» в `rules/…`).

---

## 5. Запись и проверка пути (решение контроллера, п. 2)

### 5.1 Правило

| Кто | Правила проекта своего решения | Правила проекта чужого решения |
|---|---|---|
| сессия WebUI владельца | пишет | — |
| сессия WebUI участника `rw` | — | пишет |
| сессия WebUI участника `ro` | — | 403, как прежде (`effective_write`, `api/scope.rs:306`) |
| администратор (`Principal::Admin`, `X-Zam-User`) | пишет | пишет |
| токен `rw` (агент), `rules.agent_write = true` | пишет | пишет, если участник `rw` |
| токен `rw` (агент), `rules.agent_write = false` | 403 `PROJECT_RULES_WRITE_DENIED` | 403 `PROJECT_RULES_WRITE_DENIED_MEMBER` |
| токен `ro` | 403, как прежде | 403, как прежде |

Флаг `rules.agent_write` — тот же серверный, что у Rules (`RULES_AGENT_WRITE`, `api/scope.rs:62`). Читается на
каждом запросе, как в `authorize` (`api/scope.rs:334-349`). Человеческий токен (`tokens.human`) — тоже токен: как у
Rules (`check_access` смотрит только `Principal::Token`).

### 5.2 Единый помощник
`api/scope.rs`:

```rust
/// `detail` 403 записи агента в правила проекта своего решения (M9.1, правила проекта §5).
pub const PROJECT_RULES_WRITE_DENIED: &str = "запись в правила проекта (rules/ решения) агенту \
     закрыта (rules.agent_write = false): предложите правило проекта: memory_write {path: \
     \"solution:/rules/<путь>\", content, candidate: {reason, scope: \"project\"}} (REST — POST \
     /proposals {scope: \"project\"}, CLI — zam rules candidate --project); решает человек";
/// То же в чужом решении (участник): кандидата туда нет (§8.2).
pub const PROJECT_RULES_WRITE_DENIED_MEMBER: &str = "запись в правила проекта (rules/ решения) \
     агенту закрыта (rules.agent_write = false): правило проекта чужого решения пишет человек в WebUI";

/// Запись в узел `path` пространства `space`: правило проекта (§4.1) по токену без
/// `rules.agent_write` — 403 (`role` — свой текст участнику); иначе `Ok`.
pub async fn guard_project_rules(
    st: &AppState,
    p: &Principal,
    space: &Space,
    role: Role,
    path: &str,
) -> Result<(), ApiError>;
```

Порядок проверки — от дешёвого к дорогому, настройка читается, только если она что-то решает:
1. `space.kind != Solution`, `!is_project_rules_path(path)` или принципал не токен — `Ok`;
2. `st.system.get_setting::<bool>(RULES_AGENT_WRITE)` — `true`: `Ok`;
3. иначе `ApiError::Denied(…)` — 403. Текст: `role == Role::Member(_)` — `_MEMBER`, иначе
   `PROJECT_RULES_WRITE_DENIED`.

Отказ `ro`, участника `ro` и области токена (M8.2) — раньше, своими проверками: помощник их не повторяет.

### 5.3 Точки записи узлов
Помощник зовут все точки записи узлов. Узел по id проверяется в одном месте — в `node_scope` при `Mode::Write`
после `locate` (`api/scope.rs:710-735`), по `node.path` найденного узла (живого или удалённого). Пути, которые
задаёт запрос, проверяются в обработчике.

| Маршрут | Обработчик | Что проверяется |
|---|---|---|
| `POST /nodes` (заметка и папка) | `nodes/write.rs:191` `create` | `req.path` после `space_scope` (:200) |
| `PUT /nodes/{id}` | `nodes/write.rs:311` `replace` | путь узла (`node_scope`, :318) |
| `PATCH /nodes/{id}` | `nodes/write.rs:434` `patch` | путь узла (`node_scope`, :441) |
| `POST /nodes/{id}/move {path}` | `nodes/write.rs:837` `move_to` | путь узла (`node_scope`, :844) **и** новый путь `req.path` |
| `DELETE /nodes/{id}` | `nodes/write.rs:863` `remove` | путь узла (`node_scope`, :870) |
| `POST /nodes/{id}/restore` | `nodes/write.rs:892` `restore` | путь узла (`node_scope`, :899) |
| `POST /nodes/{id}/revert` | `nodes/history.rs:137` `revert` | путь узла (`node_scope`, :145) |
| `POST /blobs` (вложение) | `blobs.rs:165` `upload` | путь узла (`node_scope`, :181) |
| `DELETE /nodes/{id}/attachments/…` | `blobs.rs:301` `remove` | путь узла (`node_scope`, :308) |
| `POST /cache/{id}/promote {to: note}` | `cache.rs:511` `do_promote` | путь `PromoteAs::Note` (`promote_as`, :467) |
| `POST /spaces/{space}/docs/import/commit` | `doc_import.rs:514` `commit` | `folder` (`folder_of`, :523) — до записи; путь каждого файла в `import_one` (:439) — ошибка файла |
| `POST /spaces/{space}/import` (архив) | `transfer/import.rs` | папки и заметки плана под `rules` — конфликты (§5.4) |
| `POST /edges` (источник — узел) | `graph.rs:468` `create` | путь узла-источника (`live_target` → `node_scope`, :492) |
| `DELETE /edges/{id}` | `graph.rs:538` `remove` | путь узла-источника ребра (узел по `es.edge` источнику) |
| `POST /proposals/{id}/accept`, `POST /nodes/{id}/rule-move` | §8.5, §9 | только человек — помощник пропускает |

Создание и удаление ребра из правила проекта — та же граница, что у Rules: там `authorize` закрывает запись в
пространство Rules целиком, и агент не ставит и не снимает связь от заметки Rules.

Другие изменяющие маршруты узлов не меняют (журналы `entries`, Vault, рёбра к узлу-цели). Внутренние работы
сервера узлов не пишут.

### 5.4 Импорт архива и документов
- **Архив** (`transfer/import.rs`): в задании импорта рядом с `reject_secret_items` (:680, вызов :1162)
  `fn reject_project_rules_items(plan: &mut Plan) -> Vec<zam_store::import::Conflict>`:
  - когда: пространство назначения — решение, принципал — токен, `rules.agent_write = false`;
  - убирает из `plan.folders` и `plan.notes` узлы с `is_project_rules_path(path)`;
  - каждый — конфликт `{id, path, reason: "rules: запись в правила проекта агенту закрыта (rules.agent_write = false)"}`
    в `conflicts` итога;
  - остальное пишется; ревизии `on_conflict=revision` поверх `rules/…` тоже не пишутся.
- **Документы** (`doc_import.rs`): `folder` под `rules` — 403 с текстом §5.2 до записи, анализ не расходуется.
  Путь файла `rules` в корне (пустой `folder`, заголовок «rules») — ошибка этого файла с тем же текстом.

---

## 6. Дайджест, пакет субагенту, восстановление (решение контроллера, п. 3)

### 6.1 Раздел
- Заголовок — `const SECTION_PROJECT_RULES: &str = "### Правила проекта";`.
- Место — сразу после `### Правила`. Строки после правил (словарь, проверенные команды, строка и мини-карта кода,
  `arrange` :4262-4277) идут после **последнего** из разделов правил в `chosen`, а не после `### Правила`.
- Под заголовком — одна строка (часть заголовка, как `IDEA_REVIEW_STEPS`, :4158):
  `const PROJECT_RULES_NOTE: &str = "Уточняют общие правила; при противоречии действует правило проекта.";`
- Раздел есть, только если в решении сессии есть хоть одно правило проекта. Пустой раздел упаковка опускает.

Вид дайджеста:

```
### Правила
общие — Общие принципы владельца … n:01M7G9JFYREPFV96YQVNSGSYQM
  …
### Правила проекта
Уточняют общие правила; при противоречии действует правило проекта.
архитектура-и-зависимости [axiom] n:01M7GA…
  Зависимости слоёв — только вниз: …
```

### 6.2 Сбор
Сбор Rules (:1926-2036) выносится в функцию, её зовут дважды:

```rust
/// Правила одного раздела (Rules или правила проекта): блоки, урезание, непоказанные.
struct RulesPart { cands: Vec<Cand>, short: HashMap<TargetRef, RuleShort>, hidden: usize, cut: bool }

async fn rule_section(
    target: usize, db: &Db, notes: Vec<zam_store::Node>, shown: fn(&str) -> &str,
    reason: &'static str, rules_max: usize, rules_tokens: usize, deadline: &mut Deadline,
) -> Result<RulesPart, ApiError>;
```

Для правил проекта:
- источник — `solution_space(targets)` (:1156) с `health.alive[i]`, заметки — `zam_store::project_rule_notes`;
- `shown` — `project_rule_rel`: в строке правила и в `rule_l1(text, shown)` — путь правила без `rules/`
  (`архитектура-и-зависимости`, а не `rules/архитектура-и-зависимости`);
- `Cand.title` — полный путь узла (`rules/…`), `Cand.reason` — `"project_rules"`;
- предел числа — тот же `rules_max` пользователя (`flags.rules_max()`, :4735), отдельно от Rules;
- предел токенов раздела — тот же `rules_tokens` (`flags.rules_tokens_max()`), отдельно от Rules;
- остальное — как у Rules: `rule_order`, `rule_l1` (маска секретов, `RULE_L1_TOKENS = 200`), `rule_head`;
- сверх пределов — строка `fn project_rules_hidden_line(n) -> String`:
  `"ZeroAIMemory: не показано — правил проекта: {n} (memory_tree solution:/rules)"`;
- обрезанное правило — та же строка `RULES_SHORT_NOTE` (:3204) в разделе правил проекта.

Строка `Lines` (:2925) получает `project_rules_hidden: usize` и `project_rules_cut: bool`. Урезание `rules_short`
общее на оба раздела (ключ — узел).

### 6.3 Резерв и предел канала
- Оба раздела — резерв сверх `digest_tokens` в дайджесте и пакете восстановления. `arrange` (:4166):
  `sec.reserved = rules_reserved && RULE_SECTIONS.contains(title)`, где
  `const RULE_SECTIONS: [&str; 2] = [SECTION_RULES, SECTION_PROJECT_RULES]`.
- **Обобщение на два раздела:**
  - `rules_reserved_at` → `fn rules_reserved_all(packed: &[Section]) -> Vec<usize>` — все резервные разделы с
    заголовком из `RULE_SECTIONS`;
  - `RulesFit` держит правила обоих разделов: у правила — индекс раздела, у раздела — своё `hidden` и своя строка о
    непоказанных (`rules_hidden_line` или `project_rules_hidden_line`); `apply` пересобирает каждый раздел;
  - шаги (1), (1′), (1″), (3) и (2) `pack_limited` (:926) и цикл `pack_rules_in_budget` (:889) не меняются по
    смыслу: «правило с конца приоритета» выбирается **по обоим разделам сразу**;
  - `pack_rules_in_budget`: «весь раздел вошёл» — все блоки обоих разделов.
- **Общий приоритет** (решение автора, §16 п. 3): `RuleShort.rank` — место правила в `rule_order` по объединению
  обоих разделов, пересчитывается после сбора обоих (`fn joint_ranks(...)`). Внутри раздела отбор до `rules_max` и
  предел токенов раздела — по своему порядку, как сейчас.
- Под пределом канала ни одно правило не пропадает молча: снятое считает строка своего раздела.

### 6.4 Учёт
Ответ `/recall`:
- `rules_tokens` — токены резервного раздела `### Правила`, как сейчас;
- новое поле `project_rules_tokens` — токены резервного раздела `### Правила проекта`, `0` без него.

При `rules_in_budget: true`, у справки препроцессинга и в контрольной группе — оба `0`, как `rules_tokens` сейчас
(:5156-5160, :5171-5172).

`session_tokens`:
- `rules` — раздел Rules, как сейчас;
- новое событие `const PROJECT_RULES_TOKEN_EVENT: &str = "project_rules"` — раздел правил проекта;
- событие запроса — `tokens − rules − project_rules`.

Отдельное событие — решение автора (§16 п. 4).

### 6.5 Раздел `### Решение`
Корни решения (:2043-2052) без узла-папки `rules`: фильтр `!(n.kind == Folder && n.path == PROJECT_RULES_DIR)` до
подсчёта `roots_more`. Заметка с путём `rules` остаётся (она не каталог).

### 6.6 Пакет субагенту (`brief`)
- `rules_l0` (:2408) обобщается: `async fn rules_l0(health, deadline, rules_max, project: bool) -> Result<Vec<Cand>, ApiError>`.
  Строки L0 `<путь правила> — <L0> [надёжность] n:<id>`, маска L0 — как сейчас.
- `brief` (:2464) кладёт `(Some(SECTION_PROJECT_RULES), rules_l0(…, true))` сразу после Rules.
- Заголовок раздела — со строкой `PROJECT_RULES_NOTE`. Правила — в бюджете пакета, как L0 Rules.
- `section_limit` (:4050): `Some(SECTION_PROJECT_RULES) => rules_max` у `Event::Brief` и в дайджесте.

### 6.7 Восстановление
Пакет восстановления — тот же `digest(recovery = true)`: раздел и резерв такие же, как в дайджесте.

### 6.8 Участник чужого решения
Цель запроса — база владельца с пространством решения (`resolve_targets`, `api/search/targets.rs:252-259`).
`solution_space(targets)` даёт его, правила проекта читаются из базы владельца, как остальное пространство решения.
Пределы — пороги самого участника (как у Rules, `recall/mod.rs:4725-4736`).

---

## 7. Подсказки, проверка, статус (решение контроллера, п. 4)

### 7.1 Подсказка к запросу
`api/recall/prompt.rs:244`: заметка — кандидат в подсказку, если `space_kind == "rules"` **или** `space_kind ==
"solution"` и `is_project_rules_path(path)`. У правила проекта (:282-297):
- `lead` — `"правило проекта "`;
- заголовок — путь правила без `rules/` (› секция, если есть);
- `reason` — `"project_rules"`.

Прочие заметки решения в подсказки по-прежнему не идут.

### 7.2 Ночная проверка
`check/run.rs:432` → `fn hintable(p: &Probe, rules: Option<Id>, project_rules: &HashSet<Id>) -> bool`. Цель `n:` —
подсказываемая, если проба в Rules или узел — правило проекта. Множество `project_rules` — id заметок
`project_rule_notes` каждого пространства решения базы; собирается один раз на прогон рядом с `rules` (:472).

### 7.3 `GET /index/status?only=rules`
- Решение — параметр запроса `solution=<GUID>` (новое, сильнее заголовка) или `X-Zam-Solution` (`header_solution`,
  `api/index.rs:301`). WebUI заголовок не шлёт и берёт параметр.
- В объекте `rules` — поле `project`:

```json
{"rules": {"solution": "<GUID>|null", "count": 13, "l1_tokens": 1840, "warn_count": 10, "warn_tokens": 1500,
           "warning": "rules_heavy",
           "project": {"solution": "<GUID>", "count": 3, "l1_tokens": 410, "warn_count": 10,
                       "warn_tokens": 1500, "warning": null}}}
```

- `project` считает `async fn project_rules_of(db, space_id, guid, warn) -> Result<Value, StoreError>`: заметки
  `project_rule_notes`, L1 — `rule_l1(text, project_rule_rel(path))`. Кэш `RULES_L1_CACHE` (:171) — по id
  пространства решения.
- `warning: "rules_heavy"` — по порогам пользователя запроса (`rules.warn_count`, `rules.warn_tokens`), отдельно для
  проекта.
- Доступ — `space_scope(guid, Mode::Read)`. Участнику — база владельца.
- `project: null`, если решения нет в запросе, нет доступа, решение вне области токена, сбой чтения (WARN) или у
  администратора без `X-Zam-User`. Каталога нет — нули.
- Полный ответ `/index/status` — то же поле `rules.project`; у `dbs[]` поля нет.

---

## 8. Кандидаты (решение контроллера, п. 5)

### 8.1 Цель
`works/rules.rs`:

```rust
/// Цель правила (M9.1, правила проекта §8.1): поле API `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RuleScope { #[default] All, Project }

/// Где лежат правила цели: Rules или каталог `rules/` своего решения.
#[derive(Debug, Clone)]
pub struct RuleTarget {
    pub scope: RuleScope,
    /// Пространство Rules или пространство решения — `proposals.space_id`.
    pub space: Id,
    /// GUID и имя решения (`Project`).
    pub solution: Option<(SolutionGuid, String)>,
}

impl RuleTarget {
    pub async fn all(db: &Db) -> Result<RuleTarget, StoreError>;
    /// Решение `guid` в **личной** базе `db`; в реестре с другим владельцем — `RuleError::ForeignSolution`
    /// (422), нет — `RuleError::NoSolution` (404).
    pub async fn project(st: &AppState, db: &Db, guid: &SolutionGuid) -> Result<RuleTarget, RuleError>;
    /// Цель предложения по его `space_id`.
    pub async fn of_space(db: &Db, space: Id) -> Result<RuleTarget, StoreError>;
    /// Путь узла по пути правила: `All` — тот же, `Project` — `rules/<путь>`.
    pub fn node_path(&self, rule: &NodePath) -> NodePath;
    /// Адрес для текстов: `rules:/<путь>` | `solution:/rules/<путь>`.
    pub fn address(&self, rule: &str) -> String;
    /// Заметки цели с текстом текущей ревизии, по пути (обобщение `rule_notes`, :395).
    pub async fn notes(&self, db: &Db) -> Result<Vec<(Node, String)>, StoreError>;
}
```

- `space_id` предложения — пространство цели: Rules или решение. Пространство решения — в личной базе
  пользователя.
- Ограниченный токен (M8.2) видит и считает предложения пространств своей области — `in_token_scope`
  (`api/proposals.rs:251`) и `ScopeFilter` работают без правок.
- `RuleError` (`works/rules.rs:81`) — новые варианты с ответами §8.2:
  - `SolutionRequired` — 400;
  - `NoSolution` — 404;
  - `ForeignSolution` — 422.

  У элемента ночной работы все три — отказ элемента с тем же текстом.

### 8.2 `POST /proposals`
Тело (`CreateBody`, `api/proposals.rs:284`, `deny_unknown_fields`) — новые поля:
- `scope?: "all" | "project"` (по умолчанию `all`);
- `solution?: "<GUID>"` — решение цели `project`; нет — `X-Zam-Solution`.

Решение:
- обоих нет — 400 `scope: project — укажите solution (GUID решения) или заголовок X-Zam-Solution`;
- решения нет в реестре — 404;
- решение чужое (не в личной базе) — 422 `правило проекта чужого решения пишет человек в WebUI`;
- решение вне области ограниченного токена — 403 `/problems/token-scope` (`require_solution_in_scope`).

**Путь** — `fn rule_path(raw: &str, scope: RuleScope) -> Result<NodePath, RuleError>` (обобщение `works/rules.rs:163`):

| `scope` | Принимается | Иначе |
|---|---|---|
| `all` | `rules:/<путь>`, `<путь>` | 400, как сейчас |
| `project` | `solution:/rules/<путь>`, `<GUID>:/rules/<путь>` (тот же GUID, что цель), `<путь>` | 400 `path: путь правила проекта — solution:/rules/<путь> или путь под rules/` |

Хранится путь правила без `rules/`.

**Проверки** — `check_candidate(st, db, owner, target: &RuleTarget, path, content, reason)` (:690) в пределах цели
(§8.3).

**Отсев повторов.** `dedup_key`:
- у `all` — прежний `key_text(Rule, path, content)`;
- у `project` — `key_text(Rule, "<GUID>:/rules/<путь>", content)`.

Тот же текст в разных целях — разные предложения.

Ответ — как сейчас. 403 человеку — текст «кандидата предлагает агент; человек пишет правило сам».

### 8.3 Проверки в пределах цели
- `check_free(db, target, path)` — свободен узел `target.node_path(path)` в `target.space`. Занят — 409
  `code: path_taken`, адрес в тексте — `target.address(path)`.
- `similar_rules`, `rules_all`, `overlapping_rules`, `rule_scores`, `rule_vector_scores` (:420-688) принимают
  `&RuleTarget`: заметки — `target.notes(db)`; векторный фильтр — `space_ids: vec![target.space]` и у `Project`
  ещё `path_prefix: Some("rules")` (`zam_index::VectorFilter::path_prefix`); живые id — только заметки цели.
- `rules_tokens(db, target, add)` (:718) — сумма строк правил цели (путь правила, `rule_l1`).
- Общее правило и правило проекта друг другу не дубли: правило проекта уточняет общее (п. 3 решения).

### 8.4 Карточка
`proposal_json` и `mark_*` (`api/proposals.rs:139-237`) — новые поля у `type: rule`:
- `scope: "all" | "project"`;
- `solution: "<GUID>" | null`.

Оба поля выводятся из вида пространства `space_id`: справочник `list_spaces` базы читается один раз на ответ и
передаётся в `proposal_json`. Поле `space` (id пространства цели) — прежнее; WebUI берёт имя проекта по нему. `GET /proposals/{id}` (:647):
`rules_tokens {now, after}` и `overlap` — по цели (`RuleTarget::of_space`). Текст адреса в `overlap[].path` — путь
правила.

### 8.5 Принятие
`AcceptBody` (:707) — новые поля:
- `scope?: "all" | "project"`;
- `solution?: "<GUID>"`.

Цель принятия:
- полей нет — цель предложения;
- `scope: "all"` — Rules;
- `scope: "project"` без `solution` — решение предложения; предложение `all` — 400
  `solution: укажите GUID своего решения`;
- `solution` чужого решения — 422 (текст §8.2).

Дальше:
- `rule_path(path, scope)`, маска (:808), `check_free` в цели;
- заметка — `create_note_in` (`nodes/write.rs:253`) в `space_scope(<GUID>|"rules", Mode::Write)`;
- сообщение ревизии — `origin_message` (`works/rules.rs:740`), как сейчас; путь занят — 409 `path_taken` с адресом
  цели;
- `append_to` (`accept_rule_append`, :867) — заметка `n:<id>` должна быть правилом цели (в Rules или `rules/` своего
  решения цели), иначе 422 `append_to: такого правила нет в выбранной цели — выберите действующее правило`.

Ответ — `{proposal, note}`. `note.space` — пространство цели.

**Смена цели при принятии.** `space_id` предложения меняется на пространство новой цели в той же записи решения:
`zam_store::proposals::Decision` (`zam-store/src/proposals.rs:452`) получает поле `space: Option<Id>`, `None` — без
изменения. Карточка (`scope`, `solution`) и ссылка на заметку после принятия показывают, куда правило ушло.

### 8.6 MCP
`memory_write … candidate` (`mcp/tools.rs:1600`):
- `candidate: {reason, basis?, scope?: "all" | "project"}`.
- Нет `scope` — цель по форме пути: `solution:/rules/…` и `<GUID>:/rules/…` — `project`, иначе `all`.
- `scope` и путь расходятся (`all` и `solution:/…`, `project` и `rules:/…`) — ошибка аргумента
  `candidate.scope: project — путь solution:/rules/<путь>; all — rules:/<путь>`.
- У `project` в тело `POST /proposals` идут `scope: "project"` и `solution` (GUID пути или `X-Zam-Solution`).
- Ответ: `Кандидат в правила проекта o:<id> solution:/rules/<путь> — решает человек (WebUI «Предложения»); свои —
  GET /proposals?author=me`.
- Схема (:295):
  - описание `candidate`, до 300 символов: `кандидат в правила вместо записи: scope all — Rules (path rules:/<путь>),
    project — правила проекта (path solution:/rules/<путь>); content до 200 токенов, без URL и блоков кода; reason
    20–2000 символов; решает человек`;
  - свойство `scope` `{"type": "string", "enum": ["all", "project"]}`.
- Описание инструмента `memory_write` (:115-119) не меняется: предел 300 символов (`tests/mcp.rs:153`).
- `reason` без значения — `candidate.reason: почему это правило для всех проектов или для этого проекта`.

### 8.7 CLI
`crates/zam-cli/src/cmd/rules.rs`, `main.rs` (`RulesCmd::Candidate`):
- `zam rules candidate <путь> --file F --reason R [--basis ID]… [--project]`;
- `--project` — `scope: "project"`, `solution` — `solution_guid(ctx, None)` (`crates/zam-cli/src/cmd/mod.rs:459`):
  нет `solution.toml` — код 1 (`EXIT_CONFIG`) с прежним текстом «решение не задано: --solution GUID или
  .zeroaimemory/solution.toml в текущем каталоге или выше»;
- путь — `rules:/<путь>` и `<путь>` без `--project`; `solution:/rules/<путь>`, `<GUID>:/rules/<путь>` и `<путь>` с ним;
- старый сервер отвечает на незнакомое поле `scope` ошибкой разбора тела. `old_server(ctx, e, &[400, 422],
  "project_rules", …)` (`crates/zam-cli/src/cmd/mod.rs:448`) сверяет признак в `/health`; признака нет — код 1
  (`EXIT_CONFIG`) `сервер не поддерживает правила проекта: обновите zam-server до 0.0.36-m9.1 или новее`;
- строка успеха — `o:<id> — кандидат в правила проекта solution:/rules/<путь>: решает человек (WebUI «Предложения»)`;
- `zam rules candidates` — адрес по `scope` карточки: `rules:/<путь>` или `<GUID>:/rules/<путь>`.

### 8.8 Ночная работа `rules`
- **Источники** (`collect`, :820) — прежние. У источника из решения — сигнал `project: <имя решения>` (строка
  `project: …` записи пакета, `works/package.rs:105-108`).
- **Инструкция** (`INSTRUCTION_RU/EN`, :756-777) — специфичное одному проекту предлагается с целью `project`,
  решение о поведении продукта — по-прежнему `skip`. Текст ниже. Предел — 300 токенов (тест
  `instruction_within_budget`, :1304). Сохраняются фразы теста :1297-1299: «разрабатываемого продукта», «уже
  покрыто», «product being built». Не влезает — пример сокращается до «ключи из Vault — решение продукта; не ищи
  секреты в обход хранилища — правило агента» (en — так же).

  RU:
  > Для каждой записи реши, есть ли в ней правило работы агента — поведение агента, а не факт продукта. Решение о
  > поведении разрабатываемого продукта — не кандидат: {n, skip}. Пример: «программа берёт ключи из Vault и при его
  > недоступности ждёт» — решение продукта; «секреты не ищи в обход хранилища» — правило агента. Да — {n, rule:
  > {path, title, content, scope}, reason}: scope "all" — правило верно в любом проекте, "project" — только в
  > проекте записи (у неё есть строка «project: <имя>»); path — свободный путь среди правил цели (сегменты через
  > «/»), title — короткое имя правила, content — повелительно, до 200 токенов, без URL и блоков кода, у "all" — и
  > без путей проекта; reason — почему правило для всех проектов или для этого проекта (20–2000 символов). Запись
  > n="0" — действующие правила (Rules и правила проектов: путь и L0), итога для неё нет: правило уже покрыто — skip
  > с путём, пересекается — назови его в reason. Итог не меняет память: кандидата принимает человек.

  EN:
  > For each record decide whether it holds an agent working rule — the agent's behaviour, not a product fact. A
  > decision about the behaviour of the product being built is not a candidate: {n, skip}. Example: “the program
  > reads keys from Vault and waits when it is down” is a product decision; “do not look for secrets around the
  > vault” is an agent rule. Yes — {n, rule: {path, title, content, scope}, reason}: scope "all" — the rule holds in
  > any project, "project" — only in the record's project (it has the line “project: <name>”); path — a free path
  > among the target's rules (segments joined by “/”), title — a short rule name, content — imperative, up to 200
  > tokens, without URLs and code blocks, for "all" also without project paths; reason — why it is a rule for all
  > projects or for this project (20–2000 characters). Record n="0" lists the current rules (Rules and project
  > rules: path and L0) and takes no result: already covered — skip naming it, overlapping — name it in reason. The
  > result does not change memory: a human accepts the candidate.

- **Схема** (`SCHEMA`, :779):
  `{"items": [{"n": 1, "rule": {"path": "…", "title": "…", "content": "…", "scope": "all|project"}, "reason": "…"}], "skip": "<причина>"?}`.
- **Контекст** `n="0"` (`context`, :935) → `context(db, rules: Id, projects: &[(Id, String)], budget)`:
  - после заметок Rules — правила проекта решений, чьи источники есть в пакете, строками
    `- проект «<имя>»: <путь правила> — <L0>`;
  - тот же предел записи (`min(budget/4, 1500)`) и порядок: сначала пути, хвост — `- ещё правил: N`, затем L0;
  - заголовок записи — «Действующие правила (Rules и правила проектов) — не повторяй их (итога для этой записи нет)».
  - поправка 2026-12-08, M9.1 T14: строк правил в записи — всего до 50 (`RULES_TITLES_MAX`, общий с Rules), правилам
    проектов из них гарантировано до 25; свободное место одной стороны берёт другая. Не вошедшие в список — в том же
    хвосте «ещё правил: N».
- **Проверка элемента** (`accept`, :1041):
  - `rule.scope` нет — `all`; не `all`/`project` — отказ `scope: all или project`;
  - `project` у источника не из решения — отказ `scope project — только у записи решения (строка project:)`;
  - цель `project` — решение источника (`zam_store::works::ref_spaces`);
  - `check_candidate` — с целью, «тот же путь в итоге» — по паре (цель, путь).
- **Запись** — `zam_store::works::ItemWrite::Rule` (`zam-store/src/works.rs:581`) получает поле
  `space: Option<Id>`: `None` — пространство работы (Rules), `Some` — решение. В `finish` (:704-729) —
  `NewProposal { space: space.unwrap_or(w.space_id), … }`. `dedup_key` — прежний `key_source` (источник предлагается
  один раз, в любую цель).

### 8.9 «Объяснить»
`works/explain.rs`:
- кнопки по умолчанию (:136) у цели `project`: «Добавить в правила проекта» — «правило будет в каждой сессии проекта
  «<имя>»»; «Не добавлять» — «правила проекта не меняются; источник больше не предлагается»;
- текст объяснения (:533-560): `Объяснение кандидата в правила проекта «<имя>»: solution:/rules/<путь>`, строка
  `Правила проекта в каждой сессии проекта: сейчас ~{now} токенов, с правилом ~{after}`;
- `rules_tokens` и `overlapping_rules` — по цели.

### 8.10 Счётчики
`GET /proposals/counts` → `{rules, tidy}` (:461): `rules` — открытые кандидаты обеих целей. Предел открытых
`PROPOSALS_OPEN_MAX = 50` — общий. Смысл чисел не меняется.

---

## 9. Перенос правила (решение контроллера, п. 6)

**Маршрут** — `POST /api/v1/nodes/{id}/rule-move`, тело `{to: "all" | "project", solution?: "<GUID>", path?: "<путь правила>"}`,
в `memory_routes`.

**Кто:** только человек — сессия WebUI или администратор с `X-Zam-User`. Токену — 403
`перенос правила — только человек в WebUI`.

**Источник** — живая заметка личной базы пользователя:
- в Rules (тогда `to: "project"`);
- или под `rules/` своего решения (тогда `to: "all"` или `"project"` другого своего решения).

**Цель:**
- `to: "project"` — `solution` обязателен (GUID своего решения);
- `path` по умолчанию — путь правила источника.

**Ответы:**

| Случай | Ответ |
|---|---|
| успех | 200 `{node: <Node новой заметки>, from: "n:<id источника>"}` |
| источник — папка, удалён, не правило | 422 `переносится живая заметка правила: Rules или rules/ своего решения` |
| источник или цель в чужом решении | 422 `перенос правила — только в своей базе: Rules и свои решения` |
| цель совпадает с источником | 422 `правило уже в этой цели` |
| у источника есть вложения | 422 `у правила есть вложения — перенесите их вручную` |
| цель переноса удалена между проверкой и записью | 422 `цель переноса удалена — выберите другую цель` (поправка 2026-12-08, M9.1 T14) |
| путь занят | 409 `{code: "path_taken", path: "<адрес>", node: "n:<id>"}`, `путь <адрес> уже занят заметкой n:<id> — передайте другой path` |
| нет `solution` у `to: project` | 400 `solution: GUID своего решения` |
| текст источника не принят хранилищем (например, неизвестная `certainty:` во frontmatter) | 422 с текстом хранилища (поправка 2026-12-08, M9.1 T14) |
| решения `solution` нет | 404 (поправка 2026-12-08, M9.1 T14) |
| `solution` у `to: all` | 400 `solution — только у to: project` (поправка 2026-12-08, M9.1 T14) |
| GUID в `path` (`<GUID>:/rules/…`) — не решение цели | 400 `path: решение пути <GUID> — не решение цели <GUID>` (поправка 2026-12-08, M9.1 T14) |

**Запись** — одной транзакцией писателя, новая функция `zam-store/src/nodes/tree_ops.rs`:

```rust
/// Перенос заметки в другое пространство той же базы: новая заметка `dst_path` с текстом текущей
/// ревизии источника (ревизия 1, сообщение `a.message`) и мягкое удаление источника (как
/// `delete_node`: в корзину вместе с историей и связями). Путь занят — `Conflict`.
pub async fn relocate_note(db: &Db, src: Id, dst_space: Id, dst_path: NodePath, a: Attribution)
    -> Result<Node, StoreError>;
```

- Сообщение ревизии новой заметки — `перенесено из <адрес источника> (n:<id>)`.
- Надёжность и frontmatter — в тексте, переносятся с ним.
- Рёбра и история остаются у источника в корзине: «Восстановить» возвращает его.
- Затем:
  - `render_gen.bump_space` обоих пространств;
  - `index.notify`, `docs.notify`;
  - аудит `rule.move {from: "n:<id>", to: "n:<id>", from_space, to_space}` без текста.

---

## 10. WebUI (решение контроллера, п. 7)

Всё новое — при `hasFeature('project_rules')`. Без признака дерево и страницы — прежние.

### 10.1 Дерево (`web/src/components/Tree.svelte`)
- У каждого решения — своего и чужого — первым пунктом под строкой решения (до журналов) строка «Rules»:
  - значок `rules`, как у личного Rules;
  - `title` — «Правила проекта: в начале каждой сессии этого проекта»;
  - раскрытие показывает узлы под путём `rules` через `nodeList`;
  - папки `rules` нет (404 дерева) — список пуст, «Пусто», не ошибка.
- Меню строки «Rules» решения:
  - «Новое правило» — `askCreate` с базой `rules`, создаёт `rules/<имя>`; папку заводит сервер;
  - только при `canWrite`, у участника `ro` — меню нет.
- Плашка «много правил» у строки «Rules» решения:
  - данные — `rulesStatus(uid, guid)` → `rules.project` при раскрытии решения;
  - текст в `title` и заметке под строкой — `projectRulesHeavyText(r)`: «Правил проекта много: N, L1 в сумме ≈ T
    токенов — дайджест каждой сессии проекта выдаёт их сверх бюджета. Порог — C правил или K токенов: объедините или
    сократите правила либо поднимите порог.» и ссылка «Настройки» (`rulesSettingsHref`);
  - перечитывается после записи в `rules/…` этого решения (как :200-201).
- Корневой список узлов решения не показывает папку `rules` (фильтр в `nodeList` на корне пространства решения).
  Заметка с путём `rules` остаётся в списке.

### 10.2 «Предложения → Правила» (`web/src/routes/Proposals.svelte`)
- Строка списка и карточка — цель: «Общие (Rules)» или «Проект «<имя>»» (имя — `projectName(card.space)`).
- Кнопка решения — «Добавить в Rules» или «Добавить в правила проекта»: `ruleButtons(tokens, scope, name)`
  (`web/src/lib/tidyCard.ts:609`), у проекта — «правило будет в каждой сессии проекта «<имя>»».
- Строка токенов — `rulesTokensText(t, scope)` (`web/src/lib/worksText.ts:708`): «Rules в каждой сессии: …» или
  «Правила проекта в каждой сессии проекта: …».
- Окно принятия (:957-990): поле «Куда» — `<select>`:
  - «Общие (Rules) — для всех проектов»;
  - «Проект «<имя>»» — по каждому своему решению (`listSpaces` пользователя);
  - по умолчанию — цель предложения;
  - смена цели шлёт `scope` и `solution` (`acceptProposal`, `web/src/lib/worksApi.ts:553`);
  - «Дописать в «…»» — только правила цели предложения (окно без выбора цели).
- Ссылки на заметки (`noteHref`, :576) — по цели: `space: 'rules'` или GUID решения.
- Тексты «Добавлено в Rules: rules:/…» — по цели: «Добавлено в правила проекта: solution:/rules/…».

### 10.3 Заметка правила (`web/src/components/DocView.svelte:344-346`)
Рядом с «Экспорт…» и «Править» — для заметки своей базы при `canWrite`:
- в Rules — «В проект…»: окно — выбор своего решения и путь (по умолчанию тот же);
- под `rules/` своего решения — «В общие»: подтверждение «Перенести правило в Rules? Оно будет в каждой сессии всех
  ваших проектов. Источник уйдёт в корзину.».

После 200 — переход к новой заметке, статус `role="status"` «Правило перенесено: <адрес>». 409 — текст сервера и
поле пути для правки.

### 10.4 Прочее
- `web/src/components/SessionsView.svelte:68-82` (`EVENT_TITLE`) — `project_rules: 'правила проекта (резерв дайджеста и восстановления)'`
  после `rules`.
- `web/src/routes/AgentSetup.svelte` (блок порогов, `#rules`) — строка «Пороги действуют на Rules и отдельно на
  правила каждого проекта».
- `web/src/lib/api.ts`:
  - `RulesStatus.project?: RulesStatus | null`;
  - `rulesStatus(user?, solution?)` — `index/status?only=rules&solution=…`;
  - `ruleMove(id, body)`;
  - `projectRulesHeavyText`.
- Новый `web/src/lib/projectRules.ts`:
  - `PROJECT_RULES_DIR = 'rules'`;
  - `isProjectRulePath(path)`;
  - `ruleTargetLabel(scope, name)`;
  - `ruleAddress(scope, path)`;
  - `rootWithoutRules(nodes)`.

---

## 11. Протокол агента и документы (решение контроллера, п. 8)

### 11.1 Протокол `zam guide`
`agent_setup/guide.ru.md` и `guide.en.md`, тексты синхронны.

**«Проактивное вспоминание»**, после пункта «Правила» (`guide.ru.md:233`):
> - **Правила проекта** (`### Правила проекта`, сразу за `### Правила`) — правила текущего решения из его каталога
>   `rules/` (адрес `solution:/rules/<путь>`): те же строки и то же сокращение; уточняют общие правила, при
>   противоречии действует правило проекта; «не показано — правил проекта: N» — остальные в
>   `memory_tree solution:/rules`. В пакете субагенту — строками L0.

**«Кандидаты в Rules»** (:248-258):
- в пункте «Когда» — «…и его нет в Rules. Правило только этого проекта — кандидат в правила проекта (ниже)»;
- новый пункт после «Как»:
  > - **Правило одного проекта** — `memory_write {path: "solution:/rules/<путь>", content, candidate: {reason,
  >   scope: "project"}}`; CLI — `zam rules candidate <путь> --project …`; REST — `POST /proposals {…, scope:
  >   "project", solution?}`. Только для своего решения: в чужом — 422, правило проекта чужого решения пишет человек
  >   в WebUI. Путь, почти-дубли и пересечения проверяются среди правил проекта; `reason` — почему правило для этого
  >   проекта.
- пункт «Запись в Rules без права» дополняется: «…; запись в `rules/` решения — так же: 403 с подсказкой кандидата
  `scope: "project"`».

**«Внутренние работы → Качество вида»** (:150): «…кандидат в Rules — правило для всех проектов…; правило только
для проекта записи (строка `project:`) — `scope: "project"`».

**«Пространства»** (:262): «…; правила проекта — каталог `rules/` решения: читаются в начале каждой сессии проекта,
пишет человек (агент — с тем же правом, что для Rules)».

Английский текст — дословный перевод тех же пунктов в тех же местах `guide.en.md`.

### 11.2 Блок инструкции
Не меняется — открытый вопрос §19 п. 1, рекомендация.

### 11.3 Документы
- **ТЗ** `docs/specs/2026-10-17-zeroaimemory-tz.md`:
  - §7.1 — строка «Правила проекта» в таблице пространств;
  - §7.15 «Кандидаты в Rules» — цель `scope`, правила проекта, ночная работа;
  - §10.3 — раздел `### Правила проекта`, резерв, учёт `project_rules`;
  - §15.1 — дерево: пункт «Rules» у решения.
- **`docs/api-compat.md`:**
  - признак `project_rules`;
  - отказ записи (§5.2);
  - `/read solution:`;
  - `index/status` `rules.project`;
  - поля `/recall` `project_rules_tokens`, событие `project_rules`;
  - `POST /proposals` `scope`/`solution`, карточка, `accept`;
  - `rule-move`;
  - MCP `candidate.scope`.
- **`docs/features.md`** — правила проекта в разделах «Заметки», «Дайджест старта», «Кандидаты в Rules».
- **`docs/cli-reference.md`** — `zam rules candidate --project`, строка `project_rules` у `zam sessions tokens`.
- **`README.md`** — строка таблицы пространств (:143) «Правила проекта» и абзац WebUI.
- **CHANGELOG** (через журнал памяти) и **`deploy/README-install.md`** — существующая корневая `rules/` становится
  правилами проекта (§4.4).

Справочники — только текущее поведение, история — в CHANGELOG (правило владельца n:01M8H77YKAEZT80FVVKEX4KKCZ).

---

## 12. API — сводка

| Запрос | Новое |
|---|---|
| `GET /health` | `features` += `project_rules` (в конец списка) |
| `POST /nodes`, `PUT/PATCH/DELETE /nodes/{id}`, `…/move`, `…/restore`, `…/revert`, `POST /blobs`, `DELETE …/attachments/…`, `POST /cache/{id}/promote`, `…/docs/import/commit`, `POST /edges`, `DELETE /edges/{id}` | 403 `PROJECT_RULES_WRITE_DENIED(_MEMBER)` для `rules/…` решения по токену без флага |
| `POST /spaces/{space}/import` | конфликты `rules: …` в итоге задания |
| `POST /read` | `solution:/<путь>` — решение из `X-Zam-Solution` |
| `POST /recall` | раздел `### Правила проекта`; поле `project_rules_tokens`; событие `project_rules` |
| `GET /index/status?only=rules[&solution=]` | `rules.project` |
| `POST /proposals` | `scope`, `solution` |
| `GET /proposals`, `GET /proposals/{id}` | `scope`, `solution`; `rules_tokens`, `overlap` — по цели |
| `POST /proposals/{id}/accept` | `scope`, `solution` |
| `POST /nodes/{id}/rule-move` | новый маршрут (§9) |
| MCP `memory_write` | `candidate.scope` |
| CLI | `zam rules candidate --project` |

---

## 13. Совместимость

- **Старые клиенты** (хуки, CLI, MCP прошлых версий) с новым сервером:
  - дайджест получает ещё один раздел — текст;
  - поле `project_rules_tokens` и событие `project_rules` — добавлены, прежние поля не меняют смысла;
  - строки `/read`, `/index/status`, `/proposals` — прежние, новые поля сверх.
- **Новый CLI со старым сервером:** `--project` → 400 «unknown field scope» → сообщение §8.7. Прочее — как прежде.
- **WebUI** — той же версии, что сервер. Без признака `project_rules` новых элементов нет.
- **Существующие данные** — §4.4. Агент, который писал в `rules/…` решения без флага, после обновления получает 403
  с подсказкой кандидата. Это поведение по замыслу, оно пишется в CHANGELOG.
- **Предложения прошлых версий** — `space_id` = Rules, `scope: "all"`: без изменений.
- **Экспорт и импорт** — формат прежний. Импорт старого архива с `rules/` по токену без флага — конфликты §5.4,
  сессией WebUI — как прежде.
- **xtask eval** (`xtask/src/eval/sessions.rs:859-880`) относит `### Правила проекта` к классу `rules` по началу
  заголовка — правки не нужно.

---

## 14. Безопасность

**Инвариант:** что дайджест читает как правило проекта, то защищено от записи агентом. Оба места зовут одну
`is_project_rules_path`, поэтому имя с другим регистром, пробелом или похожей буквой не правило проекта и в
дайджест не попадает.

**Обход запрета агенту** закрыт во всех точках §5.3:
- запись узла по id — в одном месте (`node_scope` при `Mode::Write`): правка, замена, удаление, восстановление,
  откат, вложения, ребро от правила;
- пути, которые задаёт запрос, — в обработчике: создание, перенос в каталог и из него (обе стороны), promote,
  `doc_import` (папка и путь файла), импорт архива (каждый узел плана);
- папка `rules` сама — путь `rules`: агент не создаёт, не удаляет и не переименовывает каталог.

**Где агент пишет:** участник `rw` с флагом `rules.agent_write = true` правит правила проекта владельца — флаг
серверный, как у Rules. Это записано в §5.1.

**Секреты:**
- L1 и L0 правил проекта в дайджесте, пакете субагенту и статусе маскируются, как у Rules (`rule_l1`, `mask_text`);
- кандидат с маской `‹secret›` не принимается (`check_candidate`), принятие с маской — 422;
- перенос копирует текст как есть (действует человек, значения — в его базе).

**Утечки чужого:**
- кандидат в чужое решение невозможен (422): предложения лежат в личной базе и в чужую базу не пишут;
- `index/status` чужого решения — по `space_scope(Mode::Read)`, вне доступа — `project: null` без различения
  «нет решения» и «нет доступа».

**Человек:** перенос и принятие — только сессия WebUI, аудит без текста.

---

## 15. Расход токенов

- **Дайджест:** раздел правил проекта — резерв сверх `digest_tokens`. На каждое правило — строка `<путь> [надёжность]
  n:<id>` (~15 токенов) и текст до 200. Заголовок и строка пояснения — ~20 токенов, только при наличии правил.
- **Худший случай** — второй резерв до `rules_tokens_max()` (по умолчанию 4000 токенов). Предел канала агента
  (Claude Code 9000 символов, Codex 7500 байт) по-прежнему держит весь вывод: под ним правила обоих разделов
  сокращаются по общему приоритету (§6.3).
- **Ожидаемо:** 3–5 правил проекта по 50–150 токенов — 200–700 токенов на сессию проекта. Перенос правил одного
  проекта из Rules в правила проекта **снижает** расход в остальных проектах.
- **Подсказка к запросу:** +0 вызовов — правила проекта уже в выдаче поиска решения.
- **Пакет субагенту:** строки L0 в бюджете `brief_tokens`, +~20 токенов заголовка при наличии правил.
- **Замер:** `session_tokens` `project_rules` (§6.4), страница «Сессии», `zam sessions tokens`.
- **Порог предупреждения:** `rules_heavy` у проекта показывает владельцу, что правил много.

---

## 16. Решения и отвергнутое

1. **Устройство — каталог `rules/` в решении** — решение контроллера i:01M98VD1HBEX3VKSFF1V79JGT4.
   **Отвергнуты:**
   - новый вид пространства — миграция с пересборкой `spaces` и расширение модели доступа участника;
   - правила проекта в личном Rules — не видны участникам и не уходят с экспортом решения.
2. **Проверка записи по id — в `node_scope`, а не в каждом обработчике** **[решение автора]**.
   - **За:** одна точка покрывает восемь маршрутов и все будущие, которые идут через `node_scope(Mode::Write)`.
   - **Отвергнута** проверка в каждом обработчике: пропуск одного — обход.
3. **Общий приоритет двух разделов под пределом канала — `rule_order` по объединению** **[решение автора]**.
   - **За:** «тот же порядок `rule_order`» (п. 3 решения контроллера): `axiom` проекта важнее `hypothesis` общего.
   - **Отвергнуто:**
     - «сначала сокращать проект» — теряет решения владельца проекта;
     - «сначала сокращать общие» — теряет принципы владельца ради заметок проекта.
4. **Учёт — отдельным событием `project_rules` и полем `project_rules_tokens`** **[решение автора]**.
   - **За:**
     - цену функции видно в «Сессиях» и `zam sessions tokens` без разбора текста;
     - событие и поле добавлены — старые читатели показывают незнакомое событие как есть
       (`web/src/components/SessionsView.svelte:67`, `crates/zam-cli/src/cmd/sessions.rs:35`);
     - `rules` не меняет смысла.
   - **Отвергнута** сумма в `rules`: смешала бы два резерва, оценка функции — только по тексту.
5. **Пределы и пороги — те же настройки пользователя, отдельно на каждый раздел** **[решение автора]**: «свои
   пределы … как `rules_max()`/`rules_tokens_max()`» — та же формула, свой счёт.
   - **Отвергнуты** новые настройки `project_rules.warn_*`: человек управляет порогом в одном месте.
   - **Пересмотр** — если владелец попросит отдельные пороги проекта.
6. **Цель предложения — его `space_id`, без новой колонки** **[решение автора]**: пространство однозначно задаёт
   цель, миграции нет.
7. **Перенос — новая заметка и источник в корзину**, одной транзакцией **[решение автора]**.
   - **Отвергнут** межпространственный перенос узла с историей: история, чанки, точки, рёбра и `context_prefix`
     привязаны к пространству — объём и риск несоразмерны.
   - «С историей»: история остаётся у источника в корзине и восстанавливается вместе с ним.
8. **Путь в строке дайджеста — без `rules/`** **[решение автора]**: экономит токены, читается как путь в Rules;
   адрес — `n:<id>`.
9. **`api/similar` не меняется** **[решение автора]**: правила проекта уже входят в кандидаты как заметки решения
   записи. Отдельный класс «правило проекта» в ответе — новая форма без потребителя.
10. **Отказ импорта архива — конфликты по файлам, а не 403 всему заданию** **[решение автора]**: так же, как отказ
    при секрете (`reject_secret_items`). Остальное содержимое архива пишется.

---

## 17. Проверки

Порядок проверок — решение владельца i:01M94M5NESE5F8JHQN81NC8FFY: тесты пишутся с реализацией, запускаются в
этапе «Проверка» (задача 14).

### 17.1 Модульные
- `zam_core::space`: `is_project_rules_path` — `rules` и `rules/a` — да; `Rules/a`, `rules-old/a`, `a/rules/b`,
  `правила/a` — нет; `project_rule_rel("rules/a/b") == Some("a/b")`, `project_rule_rel("rules") == None`.
- `api/scope.rs`: `guard_project_rules` — таблица §5.1 без сервера (принципал, вид пространства, путь, флаг, роль).
- `recall/mod.rs`:
  - `arrange` — строки после правил идут после последнего из разделов правил; без раздела проекта — как сейчас;
  - `RulesFit` — общий приоритет: `axiom` проекта сокращается после `hypothesis` общего;
  - `project_rules_hidden_line(2)` — точная строка.
- `check/run.rs`: `hintable` с `project_rules`.
- `works/rules.rs`:
  - `rule_path(raw, scope)` — таблица §8.2;
  - `RuleTarget::node_path` и `address`;
  - инструкции в пределе 300 токенов, фразы теста на месте;
  - `SCHEMA` содержит `"scope"`.
- `zam-store`:
  - `project_rule_notes` — папки нет, заметка `rules`, вложенные;
  - `relocate_note` — путь занят → `Conflict` без изменений, успех → источник в корзине.
- `zam-cli`:
  - `rules::rule_path` с `--project`;
  - `ORDER` в `cmd/sessions.rs` содержит `project_rules` после `rules`.

### 17.2 Интеграционные (сервер)
- **Доступ** (`tests/project_rules_access.rs`): каждая точка §5.3 по токену без флага — 403 и текст; с флагом —
  успех; человек — успех; участник `rw` (токен) — текст `_MEMBER`; участник `ro` (человек) — 403; другие папки — 201;
  импорт архива — конфликты; `/read solution:/rules/x`; `index/status` `rules.project`; признак `project_rules`.
- **Дайджест** (`tests/project_rules_recall.rs`): раздел и строка, порядок; нет правил — нет раздела; `### Решение`
  без `rules/`; резерв при малом бюджете; `project_rules_tokens` и событие; непоказанные сверх `RULES_MAX`; общее
  сокращение под `output_limit`; `rules_in_budget`; восстановление; `brief`; участник; подсказка к запросу.
- **Кандидаты и перенос** (`tests/project_rules_proposals.rs`): создание, формы пути, чужое решение, нет решения,
  дубли и пути в пределах цели, два предложения в двух целях, принятие, смена цели, `append_to`, карточка, MCP,
  ночная работа, объяснение, `rule-move` во всех случаях §9.
- **CLI** (`crates/zam-cli/tests/rules.rs`): `zam rules candidate --project`, старый сервер.

### 17.3 WebUI
- `web/test/projectRules.test.ts` — функции `projectRules.ts`, `ruleButtons` и `rulesTokensText` с целью.
- e2e `web/e2e/project-rules.spec.ts`:
  - дерево: «Rules» первым, пусто, «Новое правило», корень без `rules`;
  - плашка при пороге 1;
  - предложения: цель видна, смена цели при принятии, ссылка;
  - перенос «В проект…» и «В общие»;
  - участник `ro` видит «Rules» без меню.

### 17.4 Живая проверка (задача 14)
- В решении ZeroAIMemory человек переносит `правила/` в `rules/`.
- Новая сессия Claude Code и Codex — раздел `### Правила проекта` в дайджесте, строка пояснения, `project_rules` в
  «Сессиях».
- Запись агентом в `solution:/rules/x` — 403 с подсказкой; кандидат `scope: "project"` — в «Предложениях» с целью
  «Проект «ZeroAIMemory»».

---

## 18. Задачи реализации и объём

Объём — строки кода и тестов, тесты ≈ 40 %.

| № | Задача | Зависит от | Объём, тыс. строк |
|---|---|---|---|
| 16 | Сервер: `zam_core::space`, `project_rule_notes`, `guard_project_rules` во всех точках записи (§5), `/read solution:`, `index/status` `rules.project`, признак `project_rules` | 7 (место признака в `FEATURES`) | 1,3 |
| 17 | Дайджест, восстановление, `brief`: раздел, два резерва, общий приоритет, учёт; `### Решение`; подсказка к запросу; ночная проверка; `zam sessions tokens`; протокол `zam guide` — «Проактивное вспоминание», «Пространства» | 16 | 1,5 |
| 18 | Кандидаты: `RuleTarget`, REST, карточка, принятие, MCP, CLI, ночная работа, «Объяснить»; перенос `rule-move` и `relocate_note`; протокол `zam guide` — «Кандидаты в Rules», «Качество вида» | 16 | 1,9 |
| 19 | WebUI: дерево, плашки, «Предложения», перенос, «Сессии», «Подключение агента»; unit и e2e | 16–18 | 1,2 |

Итого — около 5,9 тыс. строк. Порядок исполнения — после задачи 13: T16 → T17 → T18 → T19 → T14 → T15.

---

## 19. Открытые вопросы к контроллеру

1. **Блок инструкции агента не меняется.**
   - **Почему.** Худший случай теста блока v11 — 497 токенов ru и 495 en при пределе 500
     (`tests/agent_setup.rs:139-143`). Подстановка `{rules}` (`agent_setup/templates.rs:111-114`, «Общие правила — в
     Rules.») есть только при `rules.agent_write = true`. Любое упоминание правил проекта — около 10 токенов: тест
     перейдёт предел. Сжатие других строк — новая версия блока v12: напоминание об устаревшем блоке во всех
     проектах и `zam init` у всех.
   - **Где агент узнаёт о правилах проекта без блока:** строка пояснения под заголовком дайджеста (§6.1), текст
     отказа записи (§5.2), протокол `zam guide` (§11.1).
   - **Варианты:**
     - А — блок не менять **(рекомендация)**;
     - Б — подстановка «Общие правила — в Rules, правила проекта — в solution:/rules/.» и сжатие другой строки, блок
       v12.
   - **Решение контроллера (2026-12-07): А.** Блок v11 не меняется; агент узнаёт о правилах проекта из строки
     пояснения раздела, текста отказа и `zam guide`. Пересмотр — при следующей версии блока по другой причине.
2. **Ловушки и приёмы решения — источники ночной работы `rules`.**
   - **Сейчас** `gotcha | pattern` берутся только из Knowledge (`source_kind`, `works/rules.rs:808-814`): «ловушка
     решения — факт проекта». С целью `project` такая ловушка (`useful ≥ 2` или `opened ≥ 3`) — естественный
     кандидат в правило проекта. Это меняет объём ночных кандидатов, поэтому вопрос.
   - **Варианты:**
     - А — брать их, только с целью `project`, элемент `all` из такого источника отклонять;
     - Б — оставить источники прежними, цель `project` — только у решений-аксиом решения (как в §8.8)
       **(рекомендация для 0.0.36: меньше объём и риск; А — следующим выпуском по замеру)**.
   - **Решение контроллера (2026-12-07): Б.** В 0.0.36 источники ночной работы прежние; вариант А — отдельной
     идеей после замера качества кандидатов (w:01M98KBK0QE7CTRE328KW37H1F).
