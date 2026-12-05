# ZeroAIMemory: справочник CLI, REST API и MCP

Подробный справочник с флагами и версиями, с которых они работают (перенесено из README 2026-11-28). Обзор команд по задачам — [README](../README.md#команды-zam); точные флаги — `zam <команда> --help`.

## CLI `zam`

Адрес и токен `zam` ищет по порядку: флаги `--url`/`--token`, переменные `ZAM_URL`/`ZAM_TOKEN`,
блок в `CLAUDE.local.md`, `CLAUDE.md` или `AGENTS.md` от текущего каталога вверх, затем
`~/.zeroaimemory/config.toml` (токен оттуда — только для найденного адреса). У всех команд есть
`--json`.

Цель команды — `[пространство:]путь` или id узла. Пространство: `knowledge`, `rules`, `human`,
`solution` или GUID решения. Без префикса берётся решение из `.zeroaimemory/solution.toml`,
а если файла нет — `knowledge`.

| Команда | Что делает |
|---|---|
| `zam status` | проверка сервера, токена (печатается префикс `zam_XXXXXXXX…`, как в списке токенов WebUI), пользователя и решения: M6.6 — строка `Решение:  «<имя>» (<GUID>) — <путь solution.toml>`, в `--json` — `solution_id`, `solution_name` (имя реестра), `solution_file_name` (имя в файле); M7.1 — источник токена с адресом `~/.zeroaimemory/config.toml [servers."<адрес>"]` (`token_source` в `--json`), у адреса без токена при токенах других серверов — код 1 до обращения к сети с подсказкой `zam init --url <адрес> --token <токен>`, ключ без адреса — примечание с командой привязки; M8.7 — строка `Хуки за 24 ч: вызовов N, срывов по сроку M (x %); чаще всего: <хук> → <запрос> K, …` по счётчику хуков проекта (`.zeroaimemory/cache/hookstat-<YYYYMMDD>.jsonl`; в `--json` — `hooks_24h {calls, timeouts, timeout_share, top}`; счётчика нет — строки нет); строка `Встроенная память <агент>: выключена (<файл>)` (или `включена — выключить: zam init (или <ключ> в <файл>)`, `по проекту не выключается: <совет>`) у каждого агента, используемого в проекте (см. `zam agent-memory status`; в `--json` — `agent_memory [{agent, state, text}]`); M8.9 — строка `Клиент:   zam <X>` после «Источник:», сервер новее — `Клиент:   zam <X> — доступна <Y>: zam update`, а на платформе без выпусков `zam` — `Клиент:   zam <X> — доступна <Y>: для этой платформы сборки zam не выпускаются — обновите вручную` (в `--json` — `client {version, update_available}`, `update_available` — `null`, если сервер не новее; сервер не ответил — печатается только `Клиент:   zam <X>`) |
| `zam update [--check] [--force] [--json]` | обновить `zam` до версии сервера (M8.9): версия сервера — `GET /api/v1/health` (токен не нужен, адрес — как у прочих команд); не новее своей — `zam <X> актуален (сервер <Y>)`, клиент новее сервера не понижается; иначе загрузка `GET /downloads/zam/<платформа>` в новый файл `zam.new.<pid>[.exe]` рядом с `zam` (`<pid>` — номер процесса обновления; до 64 МиБ), сверка SHA-256 с заголовком `X-Zam-Sha256` (сбой сети — отказ или обрыв соединения, имя не разрешилось, срок соединения 10 с, ответа 60 с или чтения тела 5 мин, — ответ 5xx или оборванная загрузка — до 3 повторов загрузки с начала через 2, 5 и 10 с, перед каждым — строка `сервер недоступен (<причина>), повтор через N с…` в stderr; 404, иной ответ, расхождение суммы и предел размера — без повтора), проба `zam.new.<pid> --version` (срок 120 с; версия должна быть новее своей) и замена файла (Linux — `rename` поверх; Windows — загрузка сначала переименовывается в `zam.new.<pid>.ready.exe`, затем работающий `zam.exe` уходит в `zam.old.exe` (занят — `zam.old-<n>.exe`), загрузка — на его место; не встала — `zam.exe` возвращается; не вернулся и он — обе копии остаются, причина называет, что переименовать в `zam.exe`) — `zam обновлён: <X> → <Y>`; отложенные копии и брошенные загрузки старше часа удаляет следующий `zam update`, дошедший до сервера (в том числе фоновый запуск автообновления); платформа без выпусков `zam` (выпускаются `windows-x64` и `linux-x64`) — `доступна <Y>, но для этой платформы сборки zam не выпускаются — обновите вручную`, код 0, без загрузки; одно обновление за раз (замок `~/.zeroaimemory/update.lock`; занят — `обновление уже идёт`); итог — `~/.zeroaimemory/update.json {from, to, at, ok, error, reported}`. `--check` — только проверить: `доступна <Y>: zam update`. `--background` — служебный режим хука: без вывода, всегда код 0, итог — только в `update.json` (`reported: false`). Сборка разработчика (`zam` из `target/debug` или `target/release`) — отказ, `--force` — обновить всё равно. `--json` — `{status, client, server, to?, error?}`, `status` — `up_to_date \| available \| unsupported \| updated \| busy \| dev_build \| failed`. Коды: 0 — актуален, доступна (`--check`), платформа без выпусков, обновлён, занято; 1 — сбой обновления, отказ сборке разработчика, нет адреса; 2 — сервер недоступен (`update.json` не пишется). Автообновление при старте сессии агента — хук `session-start` (ниже) |
| `zam init [--id G] [--name N] [--agent claude\|codex\|both\|kimi] [--url-to block\|home\|local] [--block-to agent\|local] [--exclude-local] [--compact auto\|<токенов>] [--keep-agent-memory] [--no-hooks] [--no-mcp] [--lang ru\|en] [--yes]` | подключение проекта: решение, блок инструкции, хуки, `.mcp.json`; `--url-to` — куда адрес сервера (M6.6); M7.6: `--block-to local` — блок Claude Code с адресом в `CLAUDE.local.md`, исключённом из git (`CLAUDE.md` не меняется, прежний блок из него переносится; с `--agent codex\|both\|kimi` — код 1), без флага режим сохраняется; `--exclude-local` — неотслеживаемые файлы подключения в `.git/info/exclude` (отслеживаемый изменённый — предупреждение; не git — «исключать нечего»); M8: `--agent kimi` — блок в `AGENTS.md`, MCP в `.kimi-code/mcp.json`, хуки — в пользовательский `~/.kimi-code/config.toml` (`KIMI_CODE_HOME`; общие для всех проектов, копия `config.toml.bak-zam`); M8.5: `--compact auto\|<токенов>` — порог автосжатия контекста агента (`auto` — 150000; число — 100000–1000000 или `150k`; без флага пороги не меняются): Claude Code — `autoCompactWindow` в `.claude/settings.json`, Codex — `model_auto_compact_token_limit`, `model_post_turn_compact_threshold_percent` и `compact_prompt` (только при локальном сжатии — у моделей OpenAI сводку строит сервер) в `.codex/config.toml` проекта, Kimi Code — `max_input_size` модели `default_model` в `~/.kimi-code/config.toml` (файл общий — отдельный вопрос или `--yes`, копия `config.toml.bak-zam`; модели `default_model` в файле нет — код 1 до любой записи); встроенная память агентов: после хуков — перенос её записей (как `zam agent-memory import`), затем выключение по проекту у используемых в проекте агентов (подключаемых, с каталогом или файлом настроек `.claude/`, `.codex/`, `.qwen/`, `.gemini/`, `opencode.json` или с памятью проекта): Claude Code — `autoMemoryEnabled: false` в `.claude/settings.local.json`, Codex — `[features] memories`, `[memories] generate_memories`, `use_memories` = `false` в `.codex/config.toml` (действует в доверенном проекте), Qwen Code — `memory.enableManagedAutoMemory`, `memory.enableManagedAutoDream` = `false` в `.qwen/settings.json`, Gemini CLI — `experimental.autoMemory = false` в `.gemini/settings.json` (запись в приватный `MEMORY.md` ключом не выключается), OpenCode — `experimental.home_memory = false` в `opencode.json`; файлы — под вопросом о файлах агента (или `--yes`), слиянием с сохранением прочих ключей и комментариев, неразбираемый файл (JSONC) не трогается — ключ в предупреждении; при ошибке переноса память агента не выключается («повторите zam init», код 0); глобальные файлы пользователя не меняются (Copilot — только совет: Repository Settings → Copilot → Memory); `--keep-agent-memory` — ни переноса, ни выключения |
| `zam agent-memory import [--agent claude\|codex\|qwen\|gemini\|opencode\|kimi\|cursor\|copilot\|antigravity] [--dry-run] [--include-similar] [--min-score <0.5–1>] [--json]` | перенос записей встроенной памяти агентов проекта в решение (пути и ключи по агентам — [deploy/README-install.md](../deploy/README-install.md), «Встроенная память агентов»; у `kimi`, `cursor`, `antigravity` памяти нет, `copilot` — в облаке): `feedback`, `project` → insight `decision`; `reference` и прочие → `discovery`; `user` → `discovery` в Knowledge; заголовок — `description` (иначе `name`), тело — текст записи и строка `Источник: встроенная память <агент>, <файл>`, теги `agent-memory`, `<агент>`, `<тип>`, без `certainty`; дубли — реестр `.zeroaimemory/agent-memory.json` (`{"version": 1, "entries": {"<blake3 записи>": {"id", "agent", "source"}}}`), проверка похожих на сервере (`POST /spaces/{space}/entries/similar`, и в `--dry-run`; сервер `0.0.28-m8.7`+, старый — одна строка «обновите zam-server до 0.0.28») и 409 сервера (ссылка на похожую запись, хэш вносится в реестр): вердикт сервера `duplicate` (почти дословно, тот же заголовок insight пространства записи или сходство от порога отказа 0,90) — дубль, `possible` (сходство целиком или с пунктом правила или заметки, общие ключевые слова, тот же заголовок) — возможный дубль: не пишется и не вносится в реестр, строки `возможный дубль: «…» ← <файл> — похоже на:` и под ней кандидаты `правило Rules/<путь> «…» — сходство с пунктом «…» 0,70 (n:<id>)`, `решение в решении «…» — сходство 0,80 (i:<id>)`, `заметка <путь> в решении «…» — общие ключевые слова 62 % (n:<id>)`, `решение в Knowledge «…» — тот же заголовок (i:<id>)`, затем подсказка; `--include-similar` — писать и такие (кандидаты — строками `похожее (N), переносится по --include-similar:`); `--min-score` — свой порог просмотра (по умолчанию — `insights.similar_threshold` сервера); в `--json` — `similar_check` и у агента `similar [{title, source, global, candidates}]`; вывод: `Встроенная память <агент> (<каталог>): перенесено N, возможных дублей P, дублей M, пропущено S, ошибок K.` и строки `перенесено: i:<id> «…» ← <файл>`, `дубль: «…» ← <файл> — уже перенесено \| похожая запись уже есть: i:<id>`, `пропущено: <файл> — <причина>`, `ошибка: <файл> — HTTP <код>: <текст>`; файлы агента не меняются, память не выключается; ошибка записи — код выхода первой ошибки (`перенос не завершён: ошибок K …` в stderr); `--dry-run` — план (`будет перенесено N …`, строки `+ «…» → insight <вид>, решение \| Knowledge ← <файл>`) без записи; нужно решение (`solution.toml`) |
| `zam agent-memory status [--agent <a>] [--json]` | без сервера: у агентов, используемых в проекте, — `<агент>: память <каталог> — записей N, перенесено M; <состояние>`; состояние — `выключена (<файл>)`, `включена — выключить: zam init (или <ключ> в <файл>)`, `по проекту не выключается: <совет>`, файл настроек не разбирается — `<файл>: <причина> — впишите сами <ключ>`; в `--json` — `agents [{agent, state: off\|on\|advice\|broken\|absent, text, memory {dir, items, transferred, skipped}}]` |
| `zam tree [цель] [--depth 1..5]` | дерево с краткими сводками L0 |
| `zam read <цель>… [--tier L0\|L1\|L2\|focus] [--section "A > B"] [--rev N]` | чтение Markdown как он сохранён; `--batch`, `--max-tokens N`, `--budget N`, `--if-rev N`, `--since-rev N` (дифф с ревизии, M4.5), `--locator` (часть вложения, M5) — пачкой через `POST /read` с бюджетом токенов; `--focus "<запрос>"` (M6) — оглавление и ближайшие к запросу части, пропуски с адресом `range:r<rev>:S-E`; `--range r<rev>:S-E` (M6) — ровно пропущенный текст той ревизии |
| `zam write <цель> [--file f.md] [-m сообщение] [--base-rev N] [--l0 текст]` | создать или заменить заметку (без `--file` текст читается из stdin) |
| `zam history <цель> [--diff A..B \| --revert N]` | ревизии, дифф, откат |
| `zam search <запрос> [--all] [--mode brief\|chunks\|notes] [--top-k N] [--rerank] [--budget N] [--kind K]… [--insight-kind K]… [--certainty C]… [--status S]… [--decided-by human\|agent] [--file P] [--history]` | поиск, по умолчанию Markdown-карточки; `--rerank` — серверный реранк. M6.6: бюджет ответа и фильтры `filters` флагами; бюджет или отсечка слабых срезали карточки — строка в stderr «показано K из L: бюджет — ещё N (--budget), слабые — M» |
| `zam release add <версия> [--date D] [--tag T] [--from-git [FROM..TO]] \| compare <версия> [--with prev\|<версия>] \| list [--limit N \| --all]` | релизы решения (M3); M6.6: `list` — новые первыми, строками `<id> <версия> <дата>[ тег <tag>][ · коммитов K]` |
| `zam changes flush [--since <версия\|тег\|дата\|all>] [--write [ФАЙЛ]] [--all-entries] [--no-docs \| --all-docs] [--solution G]` | буфер изменений (M8.5): записи `changelog` с последнего релиза решения — раздел `## [Unreleased]` в формате Keep a Changelog (текст записей дословно, метка `<!-- zam:c:<id> -->`; `--write` — вставка в CHANGELOG.md корня или в ФАЙЛ, повтор не дублирует, BOM и CRLF сохраняются) и «Документы к пересмотру» — документы проекта и записи памяти, которые упоминают изменённые файлы и символы, с причиной (документы-записи с датой или номером в имени — только с `--all-docs`); дайджест старта напоминает у ключевой точки (тег на `HEAD`, слияние в `main`/`master`, 20 записей и больше) |
| `zam attach <цель> <файл>` | загрузить вложение и напечатать ссылку `_attachments/…` |
| `zam docs import <файлы…> --to <[пространство:]папка> [--title T]… [--no-original] [--json]` | импорт документов в заметки (M8.6, признак `doc_import`): pdf, docx, doc, odt, rtf, txt, md, html, epub, pptx, xlsx/xls/ods/csv — до 50 файлов; заметка `<папка>/<заголовок>` (заголовок — `--title` по порядку файлов, иначе из документа или имени файла), исходник — вложением со ссылкой в конце (`--no-original` — без него); печатает `создано: n:<id> <путь>` и `не импортирован: <имя> — <причина>`; ни одной заметки — код 6. Сервер разбирает файлы по одному, до 10 мин на файл (`[docs] timeout_ms`): ответ анализа `zam docs import` ждёт до «файлов × 10 мин + 1 мин», записи — до «файлов × 1 мин + 1 мин» (M8.9) |
| `zam report <файл.md> [--title T] [--tag X]… [--area A] [--ref commit:<sha>\|file:<путь>\|note:<id>\|task:k:<id>]… [--key K] [--json]` | отчёт пользователю (M5.5): Markdown с картинками и файлами по относительным ссылкам — одним запросом; печатает ссылку на страницу WebUI |
| `zam code sync [--full] [--prune] \| status \| map [--focus <путь\|имя>]… [--task T] [--tokens N] \| sym <имя\|путь#qual> \| refs <имя> \| impact [--since C]` | карта кода решения (M5.6): синхронизация рабочей копии, карта в бюджете, карточка символа, кто ссылается, влияние правки. M6.6: секреты сигнатур клиент маскирует до отправки правилами сервера — итог строкой stderr «секреты в сигнатурах: N (файлов F) — …», список мест — `masked` в `--json` |
| `zam log insight --kind K --title T [--scope global] [--certainty C] [--evidence-file F \| --evidence-checked C --evidence-method M --evidence-result R] [--context C] [--option O]… [--chosen C] [--rationale R] [--consequences C] [--decided-by human\|agent] [--revisit-if R]` | insight (открытие, ловушка, решение); M6.6: поля решения `data.decision` флагами — только у `--kind decision` (у `zam insight supersede` без `--kind` — вид замещаемой записи), до 8 `--option`; доказательство без файла — три флага `--evidence-*` вместе; без `--certainty` — строка в stderr об умолчании агента `hypothesis`; M7.1: замещение текстом с метками `‹secret-…›` — с ревизией старой записи: `--supersedes <id> --supersedes-rev <rev>`, у `zam insight supersede <id>` — `--rev <rev>` (`If-Match`; без неё — 428) |
| `zam insight triggers <id> --trigger ВИД:ШАБЛОН… \| --clear` | правка набора триггеров insight без замещения записи (M6.6): ревизия — из записи, правка с `If-Match` (запись изменилась — код 4); печатает `<id>@<rev> триггеров K` и новый набор |
| `zam task new --title T [--next S] [--owner agent\|human] [--estimate МИН] [--link L]… [--priority low\|normal\|high]` | задача (M4.5); M6.6: владелец, оценка в минутах, ссылки и приоритет — в `data` задачи, их печатает `zam task show` |
| `zam task show k:<id> \| list [--parent k:<id> \| --top]` | карточка и лента задач (M4.5); M7.2: у общей задачи — «подзадачи: 8/13 (в работе 2, открыто 2, …)» и шаги `k:<id> [статус] «…»` (до 50), у шага — «часть: k:<id> «…» (8/13)», у давней — «в работе без обновлений N ч»; в ленте — « · 8/13»; `--parent` — шаги общей в порядке плана (все статусы, если не задан `--status`), `--top` — без подзадач |
| `zam insight\|task\|question\|idea list [--global] [--limit N \| --all]` | ленты журналов; M6.6: есть ещё записи — строка в stderr «показано N, есть ещё: --limit 200 или --all», `--all` — вся лента. Область Knowledge — `--global` у лент, записей и Vault; `--knowledge` — синоним |
| `zam idea list [--status S]… [--origin human\|agent] [--global] \| new <заголовок> [--body T\|--file F] [--priority low\|normal\|high] [--horizon YYYY-MM-DD] [--tag X]… [--origin human\|agent] [--global] \| propose <w:id> [--text T] [--space <guid>] \| accept <w:id> [--by human\|agent] [--channel chat\|cli] [--space <guid>] \| defer\|decline <w:id> [--by human\|agent] [--channel chat\|cli] \| queue [--limit N] \| review <w:id> --plan\|--return\|--decline\|--done --summary-file F [--missing T] [--basis ID]… [--similar w:ID]… [--task k:ID \| --task-title T --task-body-file F --task-priority P] [--key K]` | идеи (M5.7): лента, запись, предложение агентом, решение человека (`defer --until`, `decline --reason`); под агентом `--origin` и `--by` обязательны. M6.5: `queue` — пакет разбора, `review` — исход разбора агентом (в план, на доработку, отклонить, уже сделано) |
| `zam idea reopen <w:id> --reason T [--by human\|agent] [--channel chat\|cli] \| adopt <w:id> [--by human\|agent] [--channel chat\|cli]` | M7.6: «Вернуть на разбор» (`decide {decision: reopen}`) и «Принять как свою» (идея агента — идеей человека) — только по словам человека; сервер старше 0.0.19 на `adopt` — код 1 «сервер старше 0.0.19 — «Принять как свою» в WebUI» |
| `zam vault list [--q Q] \| get <имя> [--raw] \| set <имя> --type T [--purpose P] [--address A] [--limits L] [--secret-stdin] \| rm <имя> \| rename <имя> <новое> \| mv <имя> --to global\|solution\|<GUID>` | Vault: записи без значений, значение в stdout (раскрытие — в аудит), запись (значение — только из stdin или скрытого ввода; у `host` и `environment` необязательно), мягкое удаление, переименование, перенос между личным Vault и Vault решения (M6.6, новая ревизия). Область — `--global` (личный, для всех проектов) или `--solution G`, без них — решение из `solution.toml`. `add` — синоним `set`, `delete` — синоним `rm` |
| `zam cache put --query Q --sources ID[#секция][@rev],… [--promote note:<путь>\|insight:<вид>] < выжимка.md` | сохранить выжимку с источниками (печатает `c_<id>`); `zam cache list\|show\|rm` — список, карточка с изменившимися источниками, удаление |
| `zam export [--space S] [--path P]… [--kind K]… [--no-history] -o <файл.zip>` | экспорт пространства (M6): архив zip — заметки `.md` с frontmatter, вложения, записи журналов, связи, история; без Vault, карты кода, корзины и сессий; токен — без Human и отчётов. Загрузка идёт в `<файл>.<pid>.part` (после убитого процесса его можно удалить); сервер молчит дольше `ZAM_EXPORT_IDLE_SECS` (300 с) — код 2. В WebUI — пункт «Экспорт (.zip)» в меню пространства |
| `zam export <[space:]path\|n:id> [--format md\|pdf] -o <файл>` | экспорт одной заметки (M8.6): `md` — текст как сохранён (с frontmatter; по токену значения секретов — `‹secret›`), `pdf` — PDF, собранный сервером (Typst, встроенные шрифты; заметка до 1 МиБ, сборка до 60 с); без `--format` — по расширению `-o` (`.pdf` — PDF, иначе Markdown). Файл пишется через `<файл>.<pid>.part`. Сервер без признака `note_export` — код 1. В WebUI — «Экспорт…» в меню заметки |
| `zam import <файл.zip\|каталог> [--space S] [--own] [--on-conflict skip\|revision] [--axioms demote\|keep] [--dry-run]` | импорт пространства (M6): архив `zam export` или каталог `.md` (без `manifest.json` — все `*.md` заметки, архив чужой). Свой архив (тот же пользователь или `--own` при переезде) — id и аксиомы как есть; чужой — новые id, ссылки переписаны, аксиомы → `theorem` (`--axioms keep` — как есть). Повтор того же архива пропускается, изменившееся — в отчёт конфликтов (`--on-conflict revision` — новая ревизия). Только владелец пространства или администратор; отчёты — только из сессии WebUI; предел — `import.max_bytes` (2 ГиБ). Сервер принимает архив и выполняет импорт заданием; `zam` опрашивает его и печатает этап, Ctrl+C прекращает только ожидание; каталог упаковывается на лету, скрытые пути не переносятся |
| `zam sessions tokens [<id> \| --last N] [--by-holdout] [--subagents] [--json]` | выданное сессиям агента (M6): таблица «событие · вызовов · токенов · уже выдавалось» (Rules — строкой `rules`) и доля повторных чтений; без id — сессия агента или последняя; в строке сессии — «завершена» или «завершена без сигнала конца» (нет событий дольше 24 ч, окно закрыто без `/exit`); `--by-holdout` — отдельно контрольная группа A/B; `--subagents` (M7.2) — вместе с субагентами сессии; была выдача без сессии за 30 сут. — строка «без сессии за 30 сут.: вызовов C, токенов T»; та же сводка — на странице «Сессии» WebUI |
| `zam sessions tokens --unattributed [--days N] [--json]` | выдача без сессии (M7.2): MCP по HTTP без привязки к сессии агента — «сутки · событие · вызовов · токенов» и итог за N суток UTC (1..=366, 30); в WebUI — блок «Без сессии» страницы «Сессии» |
| `zam session snapshot --transcript <файл> [--format claude\|codex\|kimi] [--session <id>] [--json]` | снимок сессии из журнала агента вручную (M6; Kimi Code `wire.jsonl` — M8): последние запросы, изменённые файлы, команды и хвост конспекта — после маскировки секретов; сессия — `--session`, `ZAM_SESSION_ID` или id из журнала (у Kimi — каталог сессии в пути) (нет ни одного — код 1); сессии нет на сервере — регистрируется. Хуки снимают сами (`checkpoint`, `session-start`; выключатель `[hooks] session_snapshot`) |
| `zam sessions show <id> [--json]` | снимок сессии с сервера текстом (M7.5): строка «снимок сессии <id> · <время> UTC · <повод> · <полнота> · N байт», конспект, запросы, файлы, команды; M7.6 — «сессия: <начало> — <конец> UTC» (даты из журнала агента) и «задача: k:<id>» (сервер `0.0.19-m7.6`) |

```
echo "# Bash-скрипты" | zam write "knowledge:Инструменты/Bash" -m "первая версия"
zam search "перевод строки в sh" --mode chunks
zam read "knowledge:Инструменты/Bash" --section "Установка > Linux"
```

Если векторный поиск выключен (нет моделей, Qdrant недоступен), `zam search` отвечает
результатами полнотекстового поиска: в Markdown остаётся строка сервера `> degraded: <код> — <причина>`,
а в stderr печатается причина по-русски. Предупреждения ответа (например, «реранкер не
установлен» при `--rerank`) тоже идут в stderr, в Markdown — строками `> warning:`. Бюджет срезал
карточки — в Markdown строка хвоста сервера `> не поместилось по бюджету: N (budget_tokens B)`,
в stderr — «показано K из L: бюджет — ещё N (--budget), слабые — M» (сервер 0.0.13-m6.6 и новее).

Сбой сети команды, хуки и `zam mcp` переживают повторами — какие запросы повторяются, паузы и
модель недоступности описаны одним местом ниже, в абзаце «Повторы при сбое сети» раздела хуков.

Коды выхода: 0 — успех, 1 — конфигурация, 2 — сервер недоступен, 3 — токен, 4 — конфликт
ревизий (дифф в stderr), 5 — не найдено, 6 — неверный ввод. Команды журналов, Vault, связей и
доступа (`zam log`, `insight`, `release`, `vault`, `link`, `links`, `solution access`) есть с M3,
команды агента (`zam init`, `guide`, `mcp`, `hook …`, `triggers sync`, `cache`,
`solution rename`) — с M4, рабочей памяти (`zam log term`, `glossary`, `task`, `question`,
`refs check|verify`, `links file:`, `vault set --type host`, `hook subagent-start`) — с M4.5, `zam report` — с
M5.5, `zam code` — с M5.6, `zam idea` — с M5.7, `zam export`, `import`, `sessions tokens|snapshot`
(`zam session …` — то же) и `zam read --focus|--range` — с M6, `zam idea review|queue` — с M6.5,
`zam vault rm|rename|mv` — с M6.6 (`mv` — сервер `0.0.13-m6.6` и новее), `zam insight triggers`
и `zam init --url-to` — с M6.6 (сервер любой), флаги решения и
доказательства `zam log insight`, поля `zam task new`, `--all` лент, флаги бюджета и фильтров
`zam search` и `zam release list` — с M6.6, токен по адресу сервера и хук `post-tool` с
ожидаемыми кодами и строкой «не повторяй» — с M7.1 (сервер любой), `zam task list --parent|--top`,
строки подзадач `zam task show`, `zam sessions tokens --unattributed|--subagents` — с M7.2
(`--parent`, `--top`, `--subagents` и строки подзадач — сервер `0.0.15-m7.2` и новее,
`--unattributed` — `0.0.11-m6`), `zam work`, `zam check`, `zam rules` и «открыто» в `zam insight
show` — с M7.3 (сервер `0.0.16-m7.3` и новее), `zam check probes list|add|retire` — с M7.4 (`add`
и `retire` — сервер `0.0.17-m7.4` и новее, `list` — `0.0.16-m7.3`), `zam init --block-to` и
`--exclude-local` (сервер любой), `zam idea reopen|adopt` и даты в `zam sessions show` — с M7.6
(`adopt` и даты — сервер `0.0.19-m7.6`, `reopen` — `0.0.10-m5.7`), `zam changes flush` и
`zam init --compact` — с M8.5 (сервер любой), `zam agent-memory` и перенос и выключение
встроенной памяти агентов в `zam init` (`--keep-agent-memory`) — с M8.7 (сервер любой; проверка
похожих при переносе — сервер `0.0.28-m8.7`, признак `entries_similar`), `zam update` и строка
«Клиент:» в `zam status` — с M8.9 (`zam update` — сервер `0.0.33-m8.9` и новее: старый не
сообщает сумму файла `zam`; строка «Клиент:» — сервер любой, версия сервера — из `/health`). Нужный
сервер:
`--evidence-checked|method|result` (`data.evidence`) и `--all`/`--limit` (курсор `next_cursor`,
страница до 200) — `0.0.4-m3` и новее (лента задач и вопросов — с `0.0.6-m4.5`, идей — с
`0.0.10-m5.7`); поля решения (`data.decision`) и `--owner`, `--estimate`, `--link` задачи —
`0.0.6-m4.5`; `--priority` задачи — `0.0.12-m6.5`; фильтры `zam search` (`--decided-by`,
`--file`, `--insight-kind`) — `0.0.6-m4.5` (старый сервер неизвестные фильтры пропускает молча),
строка «показано K из L» — `0.0.13-m6.6`; `zam release list` — любой; см.
[deploy/README-install.md](../deploy/README-install.md). Хуки
(`zam hook … [--agent claude|codex|kimi]`) всегда выходят с кодом 0; `--agent kimi` (M8) —
вход Kimi Code, вывод простым текстом, отложенная выдача со следующим `prompt`, в проекте без
памяти — тишина. `zam hook late` (M8.7) — служебная команда: её запускает сам хук отсоединённым
процессом, когда дайджест старта или пакет восстановления не уложились в срок; она ждёт ответ до
300 с (сбой сети — повторы через 2, 4, 8, 16, 32, 64 с), ответ выводит следующий хук сессии.
Сроки хуков (M8.9): `session-start` сам поднимает сроки своих записей `zam hook …` ниже нужного
клиенту в файлах, которые правит `zam init` (`.claude/settings.json` проекта и
`CLAUDE_PROJECT_DIR`, `.codex/hooks.json` проекта, `~/.kimi-code/config.toml`) — на каждом старте,
и при выключенном выводе старта, без токена, в контрольной группе, после сбоя старта (след — в
`hooks.log`); только вверх, чужие хуки не трогает. Запись без `timeout` — по умолчанию агента
для события (Claude Code — 600 с, `UserPromptSubmit` — 30 с, `SessionEnd` — 1,5 с; Codex — 600 с,
`SessionEnd` и `Interrupt` — 1 с, предел 3 с; Kimi Code — 30 с; у Claude Code `SessionEnd`
больший `timeout` поднимает общий бюджет 1,5 с не выше 60 с): ниже нужного — срок дописывается, не
ниже — запись не старая. Поднимает только после закрепления сроков этой сессии
(`hookto-<сессия>.json`): нет id сессии или сбой записи — в этом старте не поднимает, строка в
`hooks.log`. Правка точечная: меняется только число срока (или дописывается `timeout`), остальное —
байт в байт. Файлы проекта — только внутри проекта (ссылка внутри — пишется цель, за пределы или
висячая — отказ), `config.toml` Kimi — в цель ссылки на него. Прежний текст — новой копией
каждого подъёма: файлы проекта — `.zeroaimemory/cache/backups/<агент>-<имя файла>.<UTC
YYYYMMDDTHHMMSSZ>` (кэш — в `.gitignore`, уборка кэша копии не удаляет; правку
`.claude/settings.json` и `.codex/hooks.json` закоммитьте — сроки получат все участники проекта),
Kimi — `config.toml.bak-zam`, если её нет, иначе `config.toml.bak-zam-<метка>` (копия `zam init`
не перезаписывается). Новые сроки действуют со следующей сессии агента (строка дайджеста
`ZeroAIMemory: сроки хуков ZeroAIMemory подняты в <файлы> (прежние — <копии>); действуют со
следующей сессии агента.`, копия в проекте — от корня, у Kimi — полный путь; у Claude Code
`systemMessage` `ZeroAIMemory: сроки хуков обновлены — действуют со следующей сессии`). Не
поднятое (файл только для чтения или изменился во время записи — тогда файл сверяется заново,
выше предела агента — Codex `SessionEnd` выше 3 с) — строка «сроки хуков ZeroAIMemory у агента
старые …» с советом `zam init`, причина — в `hooks.log`; сроки сессии не закреплены — подъём
откладывается до старта, на котором закрепление удастся (до него — та же строка); у Claude Code
`SessionEnd` выше 60 с старым не считается (Claude урезает срок сам); файл проекта — ссылка за
его пределы или висячая — совет «файл <путь> — ссылка вне проекта; поправьте сроки вручную»
(`zam init` откажет на той же ссылке); срок в файле уровня пользователя
(`~/.claude/settings.json`, `settings.local.json`, `$CODEX_HOME/hooks.json`) — совет поправить
вручную ([deploy/README-install.md](../deploy/README-install.md), «Сроки хуков»).
Повторы при сбое сети (хуки, команды, `zam mcp`): сбой до отправки (отказ или сброс соединения,
имя не разрешилось, сеть недоступна) повторяется у любого запроса; ответ 502, 503, 504 и обрыв уже
отправленного запроса — только у идемпотентного: `GET`, `HEAD`, `PUT`, `DELETE`, `POST /recall`,
`POST /search` и запрос с ключом идемпотентности (поле `idempotency_key` или заголовок
`Idempotency-Key`). `PUT`, `DELETE`, `PATCH` и `POST` с `If-Match` или `If-None-Match` после
отправки не повторяются (и с ключом); истёкший срок ответа и отправка тела потоком (вложения,
импорт) не повторяются. Круг повторов команд и `zam mcp` — около 30 с: столько длится перезапуск
сервера при обновлении. Сетевые хуки повторяют в своём
бюджете: паузы 0,2, 0,5, 1, 2, 4 с и дальше по 4 с, повтор — только если после паузы остаётся не
меньше 3 с бюджета (с запасом 0,17 с). Сервер недоступен — хост не ответил на соединение за 3 с и
больше или каждая попытка круга повторов — сбой до отправки или ответ 502–504 (так отвечает
обратный прокси, когда служба за ним остановлена), а круг длился 5 с и больше: метка недоступности
(`.zeroaimemory/cache/unreachable.json`, 60 с) и строка с причиной («хост не отвечает», «служба не
принимает соединения», «служба за прокси не отвечает (502–504)») в `.zeroaimemory/logs/hooks.log`;
пока метка есть, хуки делают одну попытку с окном соединения 1 с, и такая попытка её не продлевает;
ответ сервера (кроме 502–504) её снимает. Команды и `zam mcp` при сбое сети повторяют запрос через
1, 2, 4, 8 и 15 с (соединение — до 10 с; `zam status` — без повторов, 2 с); перед повтором команда
пишет в stderr `сервер недоступен (<причина>), повтор через N с…`. `zam mcp` строку не пишет (сбой —
в ответе агенту), а когда сервер недоступен по той же модели, 60 с шлёт сообщения одной попыткой,
пока сервер не ответит.

Автообновление `zam` (M8.9): хук `session-start` после дайджеста сравнивает версию сервера из
заголовка `X-Zam-Version` своих ответов со своей; сервер новее, автообновление не выключено, это
не сборка разработчика и с прошлой попытки на ту же версию прошёл час
(`~/.zeroaimemory/update-attempt.json`) — запускает `zam update --background` отсоединённым
процессом в каталоге проекта с адресом сервера в окружении `ZAM_URL` (не в командной строке),
время запуска и ошибки — строкой `обновление zam: …` в `.zeroaimemory/logs/hooks.log`. Для
платформы без выпусков `zam` фон не запускается: при включённом автообновлении — строка в
`hooks.log` не чаще раза в сутки (`~/.zeroaimemory/update-unreleased.json`), человеку — ничего;
`zam status` там советует обновить вручную. Итог
показывается на следующем старте один раз: `ZeroAIMemory: zam обновлён до <Y>` или
`ZeroAIMemory: не удалось обновить zam до <Y> (<сеть | контрольная сумма | версия | замена
файла | прочее>) — zam update` — у Claude Code в
`systemMessage`, у Codex и Kimi Code первой строкой дайджеста. Выключение — `ZAM_AUTO_UPDATE=0`
(также `false`, `no`, `off`, регистр не важен) или `[update] auto = false` в
`~/.zeroaimemory/config.toml`, хватает любого из двух; `zam update` вручную работает и тогда.

## REST API

Все эндпоинты лежат под `/api/v1` и принимают `Authorization: Bearer <токен>`. Ошибки
приходят в формате RFC 9457. Полный список — в
[ТЗ §12](specs/2026-10-17-zeroaimemory-tz.md#12-rest-api-apiv1). Уже реализованы
группы Auth, Админ (пользователи, токены, аудит, reindex), Пространства и решения, Дерево,
Узлы, Ревизии, Рендер, Вложения, `POST /search`, `GET /index/status`, а с M3 — решения и
доступ, журналы, insights и триггеры, vault и граф, а с M4 — сессии, `POST /read`, кэш выжимок,
`/recall`, `/agent-setup`, `/downloads`, вход пользователей и `/mcp`, с M4.5 — словарь,
задачи (`claim`/`release`), ответы на вопросы, ссылки на файлы (`/files/changed`,
`/files/verified`, `/file-refs`), `/recall` `recovery` и `brief`, с M5–M5.7 — вложения-документы,
отчёты, карта кода `/code/*` и идеи, а с M6 — экспорт и импорт пространства
(`GET /spaces/{space}/export`, `POST /spaces/{space}/import`), снимок сессии
(`PUT|GET /sessions/{id}/snapshot`), выданное без сессии (`GET /sessions/unattributed`), эпоха и
контрольная группа сессии (`POST /sessions {new_epoch, holdout}`), поле `timeout_ms` у `/recall`,
`Idempotency-Key` у `POST /nodes`, `PUT` и `PATCH /nodes/{id}`, с M8.6 — импорт документов
(`POST /spaces/{space}/docs/import/preview` и `…/commit`), а с M8.9 — обновление сервера
(`GET /admin/update`, `POST /admin/update/check`, `POST /admin/update/apply`; только сессия
администратора WebUI), версия сервера в заголовке `X-Zam-Version` каждого ответа, сумма
`X-Zam-Sha256` у `/downloads/zam/…` и версии клиентов по `X-Zam-Client`. Что умеет конкретный сервер —
список `features` в `GET /api/v1/health`; что сервер обещает не ломать и как клиенту узнавать
возможности — [docs/api-compat.md](api-compat.md).

```
curl -s -X POST http://<хост>:7700/api/v1/search \
  -H "Authorization: Bearer <токен>" -H "Content-Type: application/json" \
  -d '{"query": "bad interpreter", "mode": "brief", "format": "md", "budget_tokens": 800}'
```

## Администрирование `zam-server`

| Команда | Что делает |
|---|---|
| `serve [--config] [--bind] [--data-dir]` | запуск сервера |
| `hash-password` | argon2id-хэш пароля администратора |
| `migrate` | открыть все базы с миграциями и выйти |
| `models fetch\|status` | модели по `deploy/models.toml`, с проверкой SHA-256 (M2) |
| `cuda fetch` | библиотеки NVIDIA для GPU-комплекта (M2) |
| `qdrant fetch\|status\|reset` | бинарник, состояние и сброс хранилища управляемого Qdrant (M2) |
| `reindex [--user] [--space] [--full]` | пересборка векторного индекса на остановленном сервере (M2) |
| `service install\|uninstall\|start\|stop\|status\|run` | режим службы: Windows SCM или systemd (M4); на Linux `install` пишет и юниты помощника обновления `<имя>-update.path` и `<имя>-update.service` и включает путь-юнит, `uninstall` удаляет и их (M8.9). На Windows `install` (из консоли администратора, иначе код 3) до регистрации закрывает права (M8.10): каталог установки — запись только SYSTEM и администраторам, «Пользователи» читают и запускают; `--config`, каталог данных и `[backup] dir` вне него — только SYSTEM и администраторы; `[ml] models_dir` вне данных — как установка; владелец — BUILTIN\Administrators, наследование от родителя отключено; внутри — чужой владелец → администраторы, явные записи других учётных записей снимаются, `master.key` и `update\bin` не трогаются. Ссылка в дереве или жёсткая ссылка наружу — отказ со списком (ничего не меняется); профиль пользователя, каталог-предок с чужой записью, том без прав — предупреждение, кнопка обновления будет недоступна. Печатает «было → стало» (SDDL) и в конце «права закрыты: …»; уже закрытые каталоги не обходит. `install --print` — план регистрации и прав без изменений |
| `doctor [--full] [--fix] [--json] [--config] [--data-dir]` | проверка каталога данных (M7.4); у установленной службы этого exe (M8.10) — права установки: Windows — `acl:install` (каталог, `zam-server.exe`, `*.dll`, `qdrant\`), `acl:config`, `acl:data`, `acl:models`, `acl:backups`, `acl:key` (чужая запись или недоверенный владелец — `error`, чужое чтение конфигурации, данных, копий, ключа — `warn`; корень, его наследуемые записи и предки, `--full` — всё дерево); Linux от root — `perm:install`, `perm:config`, `perm:data` (проверки помощника обновления: root и без записи группе и прочим, каталог данных — пользователя службы); не служба — строка `info` «не служба — пропуск». Коды: 0 — без `error`, 1 — есть `error`, 2 — конфигурация не прочитана |
| `update check [--json]` | проверить выпуски на GitHub (`[update] repo`, `api_url`) и напечатать: текущая версия, платформа и сборка, доступная новая (дата, ссылка, архив комплекта) или «новых версий нет», «вышла X, комплекта для этой платформы нет», ошибка (M8.9); `--json` — `{enabled, checked_at, next_at, error, available, newer_without_asset}`. Коды: 0 — проверено, 1 — ошибка проверки или `[update] check = false` |
| `update status [--json]` | ход последней задачи обновления (`<data_dir>/update/status.json`): задача, шаг (идёт или итог), версии, время, пояснение, ошибка и путь к журналу помощника `<data_dir>/update/update.log` (M8.9); `--json` — `status.json` как есть, нет задачи — `null`. Коды: 0 — есть задача или обновлений не было, 1 — ошибка |
| `update apply --config <c> (--to <версия> \| --request) [--service <имя>] [--install-dir <d>] [--no-service]` | помощник обновления (M8.9): выпуск по тегу на GitHub (только `https://`), загрузка и проверка комплекта (размер, SHA-256 из `SHA256SUMS`, `--version` распакованного), остановка службы, замена файлов каталога установки с описью отката, юниты systemd, запуск и ожидание `/health` новой версии (`[update] start_timeout_s`); сбой запуска — откат (базы — `rollback` новым бинарником, файлы — по описи, прежняя версия). Только версия новее установленной. `--to` — из консоли (Linux — от root; копию каталога данных снимите сами), `--request` — запрос сервера (кнопка в WebUI; вызывают юнит systemd или сервер на Windows). `--no-service` — сервер не служба: должен быть остановлен, после замены не запускается. Коды: 0 — обновлено (или запроса нет), 1 — прочее (откат, сбой, отказ) |
| `backup [--dir D \| --zip F] [--json]` | копия сервера без остановки (M6): базы, блобы и опись `manifest.json` с SHA-256 в `<data_dir>/backups/<yyyy-MM-dd_HHmmss>/` (или `[backup] dir`, `--dir`) либо одним zip; мастер-ключ Vault в копию не входит — сохраните его отдельно |
| `restore <каталог\|архив.zip> [--replace] [--no-reindex]` | восстановление копии на остановленном сервере в пустой каталог данных (M6): суммы и версии схем проверяются до записи; `--replace` переносит прежние данные в `backups/pre-restore-…`; индекс Qdrant пересобирается из кэша эмбеддингов |

## MCP

С M4: `/mcp` по streamable HTTP без сессий, `Authorization: Bearer`, 11 инструментов
(`memory_search`, `memory_read`, `memory_cache_put`, `memory_tree`, `memory_write`, `memory_log`,
`memory_update_entry`, `memory_link`, `memory_recall`, `memory_vault`; с M5.6 — `memory_code`,
карта кода: `map`, `symbol`, `refs`, `impact`; ТЗ §13.1). Ответы —
компактный Markdown с последней строкой `~N tok`. Для агентов без HTTP-транспорта MCP — `zam mcp`
(stdio). Фрагмент `.mcp.json` пишет `zam init` или даёт «Подключение агента»; с M6 это stdio
`zam mcp`: он находит сессию агента по привязке хука `session-start`, поэтому работают пометки
«уже выдавалось» и учёт токенов по сессии. Прежний HTTP-фрагмент работает без сессии. Свой
клиент передаёт сессию заголовком `X-Zam-Session` или аргументом `session_id` у `memory_search`,
`memory_read` и `memory_recall` (оба заданы и различаются — ошибка 400), срок сбора подсказок —
`timeout_ms` у `memory_recall`, повтор записи без дубля — `idempotency_key` у `memory_write` и
`memory_log` ([docs/api-compat.md](api-compat.md)).
