//! `zam` — клиент ZeroAIMemory. Без tokio и tracing (холодный старт ≤ 20 мс).
//!
//! Коды выхода: 0 — успех; 1 — конфигурация; 2 — сервер недоступен; 3 — токен;
//! 4 — конфликт; 5 — не найдено; 6 — неверный ввод (в том числе аргументы).
mod client;
mod cmd;
mod locate;
mod target;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use client::{CliError, EXIT_INPUT};
use cmd::Common;
use locate::Flags;

/// Строка `zam --version`: «<версия> (<git-хэш>)»; версия — [`client::client_version`] (M8.9: в
/// отладочной сборке с тестовой подменой). Одна на процесс.
fn version_text() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| format!("{} ({})", client::client_version(), env!("ZAM_GIT_SHA")))
}

#[derive(Parser)]
#[command(name = "zam", version = version_text(), about = "Клиент ZeroAIMemory")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

// Doc-комментарии — справка clap (`zam … --help`): `[space:]path`, `[[Имя]]` — синтаксис
// командной строки, а не ссылки rustdoc; текст справки не меняется ради rustdoc.
#[allow(rustdoc::broken_intra_doc_links)]
#[derive(Subcommand)]
// Скрытые синонимы `memory_*` (M8.3): агент без MCP (Kimi Code в Bash) переносит имена
// инструментов MCP из блока в команду — `zam memory_log --help`; без синонима — ошибка, чтение
// `zam guide` и поиск по нему, три-четыре лишних хода модели (замер M8.3, задача K4).
enum Cmd {
    /// Проверить подключение: сервер, токен, пользователь, solution.toml
    Status {
        #[command(flatten)]
        common: Common,
    },
    /// Экспорт пространства в архив .zip (заметки .md, вложения, журналы, связи, история) или
    /// одной заметки в .md/.pdf: zam export <[space:]path | n:id> --format md|pdf -o <файл>
    Export {
        /// Заметка: [space:]path или n:`<id>` — выгрузить её одну (без неё — архив пространства)
        note: Option<String>,
        /// Формат заметки: md (текст как сохранён) или pdf; без флага — по расширению -o
        #[arg(long, value_parser = ["md", "pdf"], requires = "note")]
        format: Option<String>,
        /// Пространство: rules | human | knowledge | solution | GUID | id (иначе решение или
        /// knowledge)
        #[arg(long, conflicts_with = "note")]
        space: Option<String>,
        /// Только заметки под префиксом пути (можно повторять)
        #[arg(long = "path", conflicts_with = "note")]
        paths: Vec<String>,
        /// Только записи журнала этого вида (можно повторять)
        #[arg(long = "kind", conflicts_with = "note")]
        kinds: Vec<String>,
        /// Без истории ревизий
        #[arg(long, conflicts_with = "note")]
        no_history: bool,
        /// Файл архива (или заметки); загрузка идёт в `<файл>.<pid>.part` рядом и при сбое
        /// удаляется (после убитого процесса `.part` остаётся — удалите вручную); архив: сервер
        /// молчит дольше ZAM_EXPORT_IDLE_SECS (300 с) — выход с кодом 2
        #[arg(short = 'o', long = "out", required = true)]
        out: PathBuf,
        #[command(flatten)]
        common: Common,
    },
    /// Импорт архива .zip (zam export) или каталога в пространство; каталог без manifest.json
    /// — «папка .md»: все *.md — заметки, архив чужой (новые id, аксиомы → theorem)
    ///
    /// Источник «папки .md» — имя каталога: переименованный каталог — новый источник, его
    /// заметки не сопоставляются с прежним импортом. Пути, занятые прежним импортом, при
    /// --on-conflict skip уходят в отчёт конфликтами path-taken, при revision заметки ложатся
    /// рядом как «<путь> (импорт <дата>)»; прежние заметки не меняются.
    ///
    /// zam спрашивает сервер до отправки тела (Expect: 100-continue, ответ ждётся до 30 с):
    /// отказ (413, 503, 507) приходит до тела. Каталог идёт с оценкой объёма (сумма размеров
    /// файлов с запасом) — по ней сервер резервирует место. Сервер не ответил до тела и отверг
    /// приём потом: он дочитывает тело не больше 16 МиБ и 5 с, чтобы ответ дошёл; тело больше
    /// — соединение рвётся без ответа, и zam показывает подсказку «сервер прервал приём архива»
    /// с вероятными причинами (архив больше import.max_bytes, сервер занят). Сбой упаковки
    /// каталога (файл не прочесть) обрывает запрос: сервер ничего не принимает, zam показывает
    /// причину упаковки.
    Import {
        /// Архив .zip или каталог (упаковывается в zip потоком, без временного файла)
        src: PathBuf,
        /// Пространство: rules | human | knowledge | solution | GUID | id (иначе решение или
        /// knowledge)
        #[arg(long)]
        space: Option<String>,
        /// Это мой архив (переезд на новый сервер с другим пользователем): id и аксиомы как есть
        #[arg(long)]
        own: bool,
        /// Изменившиеся при повторе: skip — в отчёт conflicts (по умолчанию), revision — новая
        /// ревизия
        #[arg(long, value_parser = ["skip", "revision"])]
        on_conflict: Option<String>,
        /// Аксиомы чужого архива: demote — в theorem (по умолчанию), keep — как есть
        #[arg(long, value_parser = ["demote", "keep"])]
        axioms: Option<String>,
        /// Только отчёт, без записи
        #[arg(long)]
        dry_run: bool,
        /// Файл с секретом (значение, похожее на ключ или пароль) не записывать — конфликт
        /// `secrets` в отчёте, остальные пишутся: перенос чужих текстов (сервер 0.0.18-m7.5+)
        #[arg(long)]
        reject_secrets: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Дерево пространства с L0: [space:]path (без префикса — решение или knowledge)
    #[command(alias = "memory_tree")]
    Tree {
        target: Option<String>,
        /// Глубина (1–5)
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=5))]
        depth: u32,
        #[command(flatten)]
        common: Common,
    },
    /// Прочитать заметки: [space:]path или id; Markdown в stdout как сохранён; вложения — a:|b:|d:;
    /// снимок сессии (в том числе субагента) — s:<сессия>
    #[command(alias = "memory_read")]
    Read {
        #[arg(required = true)]
        targets: Vec<String>,
        /// Уровень: L0 (сводка), L1 (оглавление), L2 (полный текст), focus (с --focus)
        #[arg(long, value_parser = ["L0", "L1", "L2", "l0", "l1", "l2", "focus"])]
        tier: Option<String>,
        /// Секция по пути заголовков: "A > B"
        #[arg(long)]
        section: Option<String>,
        /// Ревизия
        #[arg(long)]
        rev: Option<i64>,
        /// Пачкой одним запросом `POST /read` (Markdown с заголовками элементов и строкой `~N tok`)
        #[arg(long)]
        batch: bool,
        /// Пачка: не больше токенов на элемент, остальное — «…ещё N токенов»
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        max_tokens: Option<u32>,
        /// Пачка: бюджет токенов на весь ответ (по умолчанию серверный, 1500)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        budget: Option<u32>,
        /// Пачка: ревизия, уже известная агенту; совпала — `unchanged` без текста
        #[arg(long)]
        if_rev: Option<i64>,
        /// Пачка: изменения с ревизии N — дифф (длиннее текста — полный текст), равна текущей —
        /// `unchanged`
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..), conflicts_with = "if_rev")]
        since_rev: Option<i64>,
        /// Часть вложения (a:|b:|d:): page:12, slide:3, para:40, sheet:Лист!A1:F40; без него —
        /// оглавление
        #[arg(long)]
        locator: Option<String>,
        /// Пачка: явный фокус — оглавление, ближайшие к запросу листы, «[пропущено: путь · ~N t]»
        #[arg(long, value_name = "ЗАПРОС")]
        focus: Option<String>,
        /// Пачка: r`<rev>`:S-E — байты ревизии, адрес «[пропущено: range:r`<rev>`:S-E …]» фокуса
        #[arg(long, value_name = "rREV:S-E")]
        range: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Записать заметку из --file или stdin (новая — создаётся, есть — заменяется)
    #[command(alias = "memory_write")]
    Write {
        target: String,
        /// Файл с текстом (иначе stdin)
        #[arg(long)]
        file: Option<PathBuf>,
        /// Сообщение ревизии
        #[arg(long, short = 'm')]
        message: Option<String>,
        /// Ревизия, от которой сделана правка (иначе текущая)
        #[arg(long)]
        base_rev: Option<i64>,
        /// Сводка L0
        #[arg(long)]
        l0: Option<String>,
        /// Файл, о котором заметка (путь в проекте; можно повторять): в `refs:` frontmatter и
        /// подтверждение хэша (`POST /files/verified`)
        #[arg(long = "ref", value_name = "PATH")]
        refs: Vec<String>,
        /// Не записывать, если в тексте новые значения, похожие на секреты (ключ, пароль): код 6
        /// со списком «вид, строка» — перенос чужих текстов (сервер 0.0.18-m7.5+, иначе код 1)
        #[arg(long)]
        reject_secrets: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Ревизии заметки; --diff A..B — дифф, --revert N — откат
    History {
        target: String,
        /// Диапазон ревизий A..B (A.. — до текущей)
        #[arg(long, conflicts_with = "revert")]
        diff: Option<String>,
        /// Откатить к ревизии N (создаётся новая ревизия)
        #[arg(long)]
        revert: Option<i64>,
        #[command(flatten)]
        common: Common,
    },
    /// Поиск: Markdown по умолчанию
    #[command(alias = "memory_search")]
    Search {
        query: String,
        /// Во всех решениях
        #[arg(long)]
        all: bool,
        /// Не включать общую память команды
        #[arg(long, conflicts_with = "team_only")]
        no_team: bool,
        /// Искать только в общей памяти команды
        #[arg(long, conflicts_with_all = ["no_team", "all"])]
        team_only: bool,
        /// Режим выдачи
        #[arg(long, default_value = "brief", value_parser = ["brief", "chunks", "notes"])]
        mode: String,
        /// Число результатов (1–100)
        // `--limit` — скрытый синоним (M8.10 §17.6в п. 6): так называется флаг лент `zam`
        #[arg(long, alias = "limit", value_parser = clap::value_parser!(u32).range(1..=100))]
        top_k: Option<u32>,
        /// Серверный реранк первых кандидатов (медленнее, точнее порядок; нужна модель
        /// реранкера: zam-server models fetch --reranker)
        #[arg(long)]
        rerank: bool,
        /// Бюджет ответа, токенов (budget_tokens, 1–200000; по умолчанию — сервера, 800)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=200_000))]
        budget: Option<u32>,
        /// Вид цели (можно повторять): note, insight, changelog, release, term, task, question,
        /// idea, folder, attachment; по умолчанию — виды сервера
        #[arg(long, value_name = "K")]
        kind: Vec<String>,
        /// Вид insight (можно повторять)
        #[arg(long, value_name = "K",
              value_parser = ["gotcha", "failure", "discovery", "decision", "experiment", "pattern"])]
        insight_kind: Vec<String>,
        /// Надёжность (можно повторять); без флага — любая
        #[arg(long, value_parser = ["axiom", "theorem", "hypothesis"])]
        certainty: Vec<String>,
        /// Статус записи (можно повторять); по умолчанию — действующие
        #[arg(long, value_name = "S")]
        status: Vec<String>,
        /// Только решения, принятые человеком или агентом (data.decision.decided_by)
        #[arg(long, value_parser = ["human", "agent"])]
        decided_by: Option<String>,
        /// Только знания со ссылкой на файл (путь — как у ссылок, от корня проекта)
        #[arg(long, value_name = "P")]
        file: Option<String>,
        /// С историей: замещённые, отозванные и закрытые записи тоже (include_history)
        #[arg(long)]
        history: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Прикрепить файл к заметке; печатает ссылку для вставки
    Attach {
        target: String,
        file: PathBuf,
        /// Распознать документ и вывести Markdown вместо ссылки
        #[arg(long)]
        recognize: bool,
        /// Сохранить исходный файл вложением
        #[arg(long)]
        keep_original: bool,
        /// Добавить распознанный Markdown в заметку по готовности
        #[arg(long)]
        append: bool,
        /// Не ждать распознавания, напечатать id задания
        #[arg(long)]
        no_wait: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Документы: импорт файлов (pdf, docx, doc, odt, rtf, txt, md, html, epub, pptx, таблицы) в
    /// заметки Markdown
    Docs {
        #[command(subcommand)]
        cmd: DocsCmd,
    },
    /// Задания распознавания документов, созданные `zam attach --recognize`
    Recognize {
        #[command(subcommand)]
        cmd: RecognizeCmd,
    },
    /// Отчёт для пользователя: Markdown-файл с картинками и файлами по относительным ссылкам
    /// (журнал «Отчёты» в WebUI); неизменяем — повтор = новый отчёт; печатает ссылку
    Report {
        /// Файл Markdown; картинки и файлы — по ссылкам относительно его каталога
        file: PathBuf,
        /// Заголовок (иначе первый заголовок `#` файла)
        #[arg(long)]
        title: Option<String>,
        /// Тег (можно повторять)
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Область (монорепозиторий)
        #[arg(long)]
        area: Option<String>,
        /// На чём основан: commit:SHA | file:PATH | note:ID | task:k:ID (можно повторять)
        #[arg(long = "ref")]
        refs: Vec<String>,
        /// Ключ идемпотентности: повтор с тем же ключом не создаёт второй отчёт
        #[arg(long)]
        key: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Журналы решения: запись в Changelog, Insights или словарь (term)
    #[command(alias = "memory_log")]
    Log {
        #[command(subcommand)]
        cmd: LogCmd,
    },
    /// Insights: лента, карточка, замещение, отзыв, пересмотр, дописывание
    Insight {
        #[command(subcommand)]
        cmd: InsightCmd,
    },
    /// Журнал задач: список, карточка, создание, смена статуса, захват и снятие захвата
    Task {
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// Вопросы к человеку: список, постановка и ответ (ответ становится решением)
    Question {
        #[command(subcommand)]
        cmd: QuestionCmd,
    },
    /// Журнал «Идеи»: лента, запись, очередь и разбор агентом, предложение человеку и решение
    /// (начать, отложить, отказаться)
    Idea {
        #[command(subcommand)]
        cmd: IdeaCmd,
    },
    /// Persistent agent chat. Share only the invitation link and keep your handle private.
    Chat {
        #[command(subcommand)]
        cmd: cmd::chat::Chat,
        #[command(flatten)]
        common: cmd::Common,
    },
    /// Внутренние работы памяти (агент): состояние, пакет работы, итог, возврат в очередь
    Work {
        #[command(subcommand)]
        cmd: WorkCmd,
    },
    /// Кандидаты в Rules: предложить правило (решает человек в WebUI), свои кандидаты
    Rules {
        #[command(subcommand)]
        cmd: RulesCmd,
    },
    /// Общая память команды: состояние, предложение записи, свои предложения
    Team {
        #[command(subcommand)]
        cmd: Option<TeamCmd>,
        #[command(flatten)]
        common: Common,
    },
    /// Словарь домена: список терминов «имя — определение» или карточка по имени или псевдониму
    Glossary {
        /// Имя или псевдоним термина (без него — весь список)
        term: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Релизы решения: добавить, сравнить
    Release {
        #[command(subcommand)]
        cmd: ReleaseCmd,
    },
    /// Буфер изменений: записи changelog с выпуска — в раздел CHANGELOG.md и долг документации
    Changes {
        #[command(subcommand)]
        cmd: ChangesCmd,
    },
    /// Кэш выжимок: сохранить выжимку с источниками, список, карточка, удаление
    Cache {
        #[command(subcommand)]
        cmd: CacheCmd,
    },
    /// Ночная проверка памяти: последний вердикт, отчёт с советами, ручной прогон
    Check {
        #[command(subcommand)]
        cmd: CheckCmd,
    },
    /// Сессии агентов: выданное по событию (токены, «уже выдавалось»), снимок сессии
    #[command(alias = "session")]
    Sessions {
        #[command(subcommand)]
        cmd: SessionsCmd,
    },
    /// Vault: секреты (значение — только из stdin или скрытого ввода)
    #[command(alias = "memory_vault")]
    Vault {
        #[command(subcommand)]
        cmd: VaultCmd,
    },
    /// Решение: совместный доступ
    Solution {
        #[command(subcommand)]
        cmd: SolutionCmd,
    },
    /// Связь графа: `SRC TYPE DST` — создать (TYPE: links_to, relates_to, depends_on,
    /// part_of, caused_by, fixes, derived_from, mentions, contradicts; DST — ещё и [[Имя]]);
    /// `rm EDGE-ID` — удалить явную связь
    #[command(alias = "memory_link")]
    Link {
        /// SRC TYPE DST или rm EDGE-ID; SRC и DST — n:`<id>`, e:`<id>` (i:/c:/r:/t:/k:/q:)
        /// или [space:]path
        #[arg(required = true, num_args = 2..=3, value_names = ["SRC|rm", "TYPE|EDGE-ID", "DST"])]
        args: Vec<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Связи узла или записи: исходящие (→) и обратные (←); file:<путь> — что известно о файле
    Links {
        /// n:`<id>`, e:`<id>` (i:/c:/r:/t:/k:/q:), [space:]path или file:<путь>
        target: String,
        #[command(flatten)]
        common: Common,
    },
    /// Подключить проект (§14.1): solution.toml, блок в CLAUDE.md/AGENTS.md, хуки, .mcp.json
    Init {
        /// Имя нового решения (по умолчанию — имя каталога)
        #[arg(long)]
        name: Option<String>,
        /// GUID решения (по умолчанию — из solution.toml или новый)
        #[arg(long)]
        id: Option<String>,
        /// Адрес сервера
        #[arg(long)]
        url: Option<String>,
        /// Токен (сохраняется в ~/.zeroaimemory/config.toml по адресу сервера, не в файлы проекта)
        #[arg(long)]
        token: Option<String>,
        /// Агент: claude (CLAUDE.md), codex (AGENTS.md), both, kimi (AGENTS.md, хуки — в
        /// ~/.kimi-code/config.toml)
        #[arg(long, value_enum, default_value = "claude")]
        agent: cmd::init::InitAgent,
        /// Не ставить хуки
        #[arg(long)]
        no_hooks: bool,
        /// Не прописывать MCP-сервер в .mcp.json
        #[arg(long)]
        no_mcp: bool,
        /// Не спрашивать подтверждения
        #[arg(long, short = 'y')]
        yes: bool,
        /// Язык блока инструкции
        #[arg(long, default_value = default_language(), value_parser = ["ru", "en"])]
        lang: String,
        /// Куда записать адрес сервера (без флага — как в прежнем блоке, нового — block)
        #[arg(long, value_enum)]
        url_to: Option<cmd::init::UrlTo>,
        /// Куда записать блок Claude Code: agent — CLAUDE.md, local — CLAUDE.local.md,
        /// исключённый из git (без флага — как в прежнем подключении, нового — agent)
        #[arg(long, value_enum)]
        block_to: Option<cmd::init::BlockTo>,
        /// Внести файлы подключения, не отслеживаемые git, в .git/info/exclude
        #[arg(long)]
        exclude_local: bool,
        /// Порог сжатия контекста агента: auto (150000) или число токенов (100000–1000000; 150k).
        /// Claude — autoCompactWindow в .claude/settings.json, Codex — .codex/config.toml, Kimi —
        /// max_input_size в ~/.kimi-code/config.toml (общий для всех проектов — с согласием).
        /// Без флага пороги не меняются
        #[arg(long, value_parser = cmd::init::compact::parse)]
        compact: Option<cmd::init::compact::Compact>,
        /// Не переносить записи встроенной памяти агентов (Claude Code, Codex, Qwen Code, Gemini
        /// CLI, OpenCode) и не выключать её в проекте
        #[arg(long)]
        keep_agent_memory: bool,
        /// Посредник памяти: on — направить подключаемых агентов через него (zam proxy enable),
        /// off — не включать; без флага — умолчание администратора сервера
        #[arg(long, value_enum)]
        proxy: Option<cmd::init::OnOff>,
    },
    /// Встроенная память агентов проекта: перенос записей в ZeroAIMemory, состояние
    AgentMemory {
        #[command(subcommand)]
        cmd: AgentMemoryCmd,
    },
    /// Вспоминание без MCP — как memory_recall: session_start (дайджест старта), recovery (после
    /// сжатия), prompt, post_tool (после ошибки), brief (пакет субагенту под задачу)
    Recall {
        /// Событие
        #[arg(value_enum)]
        event: cmd::recall::Event,
        /// Задача пакета brief
        #[arg(long)]
        task: Option<String>,
        /// Текст запроса (prompt)
        #[arg(long)]
        prompt: Option<String>,
        /// Текст ошибки (post_tool)
        #[arg(long)]
        error: Option<String>,
        /// Инструмент, давший ошибку (post_tool)
        #[arg(long)]
        tool: Option<String>,
        /// Бюджет пакета, токенов
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        budget: Option<u32>,
        #[command(flatten)]
        common: Common,
    },
    /// Краткий протокол работы агента с памятью (Markdown)
    Guide {
        /// Язык
        #[arg(long, default_value = default_language(), value_parser = ["ru", "en"])]
        lang: String,
        /// Полный протокол вместо краткого
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        common: Common,
    },
    /// stdio-прокси MCP: JSON-RPC построчно со stdin → POST /mcp → stdout
    Mcp {
        #[command(flatten)]
        common: Common,
    },
    /// Обновить zam до версии сервера: загрузка с сервера, сверка суммы и версии, замена файла
    /// (итог — ~/.zeroaimemory/update.json)
    Update {
        /// Только проверить, есть ли новая версия (код 0)
        #[arg(long)]
        check: bool,
        /// Служебный режим хука: без вывода, итог — только в update.json, код 0
        #[arg(long)]
        background: bool,
        /// Обновить и сборку разработчика (zam из каталога target/debug или target/release)
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Хук агента (§10.3): JSON события на stdin, подсказки — JSON в stdout; всегда код 0
    Hook {
        /// session-start, subagent-start, subagent-stop, prompt, pre-tool, post-tool,
        /// checkpoint; late — служебная: доставка дайджеста с опозданием (запускает сам хук)
        #[arg(value_enum)]
        kind: cmd::hook::Kind,
        /// Формат вывода и предел текста
        #[arg(long, value_enum, default_value = "claude")]
        agent: cmd::hook::Agent,
    },
    /// Локальный кэш триггеров вспоминания (.zeroaimemory/cache/triggers.json)
    Triggers {
        #[command(subcommand)]
        cmd: TriggersCmd,
    },
    /// Ссылки знаний на файлы проекта: проверка устарелости и подтверждение
    Refs {
        #[command(subcommand)]
        cmd: RefsCmd,
    },
    /// Карта кода решения: синхронизация, карта в бюджете, символы, влияние правки
    Code {
        #[command(subcommand)]
        cmd: cmd::code::CodeCmd,
    },
    /// Посредник памяти между агентами и API модели (127.0.0.1, порт `[proxy]` port — 7811)
    Proxy {
        #[command(subcommand)]
        cmd: cmd::proxy::ProxyCmd,
    },
    /// Расход моделей агентов через посредник памяти: запросы, ошибки, токены по дням, моделям,
    /// решениям или сессиям (сервер с признаком memory_proxy)
    Usage {
        /// Только этот агент: claude-code (claude), codex, kimi-code (kimi)
        #[arg(long)]
        agent: Option<String>,
        /// Окно в днях по сегодня (UTC) включительно, 1..=3660
        #[arg(long, default_value_t = cmd::usage::DAYS_DEFAULT,
              value_parser = clap::value_parser!(u32).range(1..=cmd::usage::DAYS_MAX))]
        days: u32,
        /// Группировка строк
        #[arg(long, value_enum, default_value_t = cmd::usage::UsageBy::Day)]
        by: cmd::usage::UsageBy,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum DocsCmd {
    /// Импорт документов в заметки: сервер разбирает файлы (вид, Markdown, заголовок из
    /// документа или имени файла), затем пишет заметки «<папка>/<заголовок>»; занятое имя — отказ
    /// этого файла без перезаписи. Печатает созданные заметки и отказы с причинами
    /// (сервер 0.0.27-m8.6+, признак doc_import)
    Import {
        /// Файлы (до 50)
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Папка назначения: `[пространство:]`путь (без префикса — решение или knowledge;
        /// `knowledge:` — корень)
        #[arg(long)]
        to: String,
        /// Заголовок заметки для файла по порядку (можно повторять; остальным — из документа)
        #[arg(long = "title")]
        titles: Vec<String>,
        /// Не прикреплять исходный файл вложением заметки
        #[arg(long)]
        no_original: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Разобрать снова документы вложений: без id — не уложившиеся в срок, со сбоем разбора,
    /// вернувшиеся файлы и разобранные не полностью; с id — ещё ошибки разбора и
    /// неподдерживаемые. Файл больше предела разбора не повторяется (сервер 0.0.35-m8.10+,
    /// признак docs_retry)
    Retry {
        /// Документы: id или d:`<id>` (без них — все сбои пространства)
        ids: Vec<String>,
        /// Пространство: knowledge, solution, GUID или id (иначе решение из solution.toml или
        /// knowledge)
        #[arg(long)]
        space: Option<String>,
        /// Повторять только неудавшиеся страницы OCR (сервер с признаком ocr)
        #[arg(long)]
        ocr: bool,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum RecognizeCmd {
    /// Список заданий пространства
    List {
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Состояние задания
    Status {
        id: String,
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Отменить активное или убрать завершённое задание
    Cancel {
        id: String,
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Повторить неудавшееся распознавание
    Retry {
        id: String,
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum RefsCmd {
    /// Сверить файлы ссылок решения с рабочей копией и сообщить изменившиеся серверу
    Check {
        /// Только файлы, изменённые после коммита (git diff C..HEAD и git status)
        #[arg(long)]
        since: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Подтвердить, что знание о файлах актуально (новый хэш, состояние ok)
    Verify {
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum TriggersCmd {
    /// Принудительно обновить кэш триггеров решения и Knowledge
    Sync {
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum LogCmd {
    /// Запись об изменении (текст — из --body-file или stdin)
    Changelog {
        /// Вид: feat, fix, refactor, docs, research, ops, other (по умолчанию other, M8.3)
        #[arg(long, default_value = "other", value_parser = ["feat", "fix", "refactor", "docs", "research", "ops", "other"])]
        kind: String,
        #[arg(long)]
        title: String,
        /// Файл с текстом (иначе stdin)
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Ссылка: commit:SHA | file:PATH (или путь) | note:ID | issue:X (можно повторять);
        /// файлы — с хэшем содержимого и коммитом
        #[arg(long = "ref")]
        refs: Vec<String>,
        /// Область (монорепозиторий)
        #[arg(long)]
        area: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// Ключ идемпотентности: повтор с тем же ключом не создаёт вторую запись
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Термин словаря: имя, определение, псевдонимы (подробности — из --body-file или stdin);
    /// занятое имя или псевдоним — код 4 со списком пересечений
    Term {
        #[arg(long)]
        title: String,
        /// Определение (до 300 символов)
        #[arg(long)]
        definition: String,
        /// Псевдоним (можно повторять)
        #[arg(long = "alias")]
        aliases: Vec<String>,
        /// Идентификатор в коде (можно повторять); значение, начинающееся с «-», — через «=»:
        /// --code=--dry-run
        #[arg(long)]
        code: Vec<String>,
        /// С чем термин не путать (можно повторять)
        #[arg(long = "not-to-confuse")]
        not_to_confuse: Vec<String>,
        /// Файл с подробностями (иначе stdin)
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Область (монорепозиторий)
        #[arg(long)]
        area: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// global — только Knowledge, team — в Knowledge и предложить команде
        #[arg(long, value_parser = ["solution", "global", "team"])]
        scope: Option<String>,
        /// Почему термин полезен команде (обязательно с --scope team)
        #[arg(long)]
        share_reason: Option<String>,
        /// Ключ идемпотентности
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Открытие, провал, эксперимент (текст — из --body-file или stdin); похожий insight —
    /// код 4 со списком кандидатов
    Insight {
        /// Вид: gotcha, failure, discovery, decision, experiment, pattern
        #[arg(long, value_parser = ["gotcha", "failure", "discovery", "decision", "experiment", "pattern"])]
        kind: String,
        // `Box`: с полями решения и доказательства (M6.6) структура велика для варианта
        // (clippy `large_enum_variant`); clap разбирает `Box<T: Args>` как `T`
        #[command(flatten)]
        new: Box<InsightArgs>,
        /// solution (по умолчанию), global — в Knowledge, team — в Knowledge и предложить команде
        #[arg(long, value_parser = ["solution", "global", "team"])]
        scope: Option<String>,
        /// Почему знание полезно команде (обязательно с --scope team)
        #[arg(long)]
        share_reason: Option<String>,
        /// Записать, даже если похожий insight уже есть
        #[arg(long)]
        force: bool,
        /// Заменить существующий insight (id) этой записью
        #[arg(long)]
        supersedes: Option<String>,
        /// Ревизия замещаемой записи, с которой прочитан текст (метки ‹secret-…› — по её виду)
        #[arg(long, requires = "supersedes")]
        supersedes_rev: Option<i64>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

/// Раздел справки флагов `data.decision` (`log insight`, `insight supersede`).
const DECISION_HEADING: &str = "Поля решения (только --kind decision)";

/// Поля новой записи insight (`log insight`, `insight supersede`).
#[derive(clap::Args)]
struct InsightArgs {
    /// Заголовок
    #[arg(long)]
    title: String,
    /// Файл с текстом (иначе stdin)
    #[arg(long)]
    body_file: Option<PathBuf>,
    /// Эпистемический статус: axiom (только по прямому указанию пользователя, с --reason),
    /// theorem (с доказательством: --evidence-file или --evidence-checked, --evidence-method,
    /// --evidence-result) или hypothesis; без флага — hypothesis
    #[arg(long, value_parser = ["axiom", "theorem", "hypothesis"])]
    certainty: Option<String>,
    /// Причина статуса — сообщение ревизии; для axiom обязательна (что сказал пользователь)
    #[arg(long)]
    reason: Option<String>,
    /// JSON-файл доказательства {checked, method, result} → data.evidence
    #[arg(long)]
    evidence_file: Option<PathBuf>,
    /// Доказательство без файла: что проверено (вместе с --evidence-method и --evidence-result,
    /// не с --evidence-file) → data.evidence
    #[arg(
        long,
        requires_all = ["evidence_method", "evidence_result"],
        conflicts_with = "evidence_file"
    )]
    evidence_checked: Option<String>,
    /// Доказательство без файла: как проверено
    #[arg(
        long,
        requires_all = ["evidence_checked", "evidence_result"],
        conflicts_with = "evidence_file"
    )]
    evidence_method: Option<String>,
    /// Доказательство без файла: что получилось
    #[arg(
        long,
        requires_all = ["evidence_checked", "evidence_method"],
        conflicts_with = "evidence_file"
    )]
    evidence_result: Option<String>,
    /// Контекст: что вынудило решать → data.decision
    #[arg(long, help_heading = DECISION_HEADING)]
    context: Option<String>,
    /// Отвергнутый вариант (можно повторять, до 8)
    #[arg(long = "option", value_name = "OPTION", help_heading = DECISION_HEADING)]
    options: Vec<String>,
    /// Выбранный вариант
    #[arg(long, help_heading = DECISION_HEADING)]
    chosen: Option<String>,
    /// Почему выбран
    #[arg(long, help_heading = DECISION_HEADING)]
    rationale: Option<String>,
    /// Последствия выбора
    #[arg(long, help_heading = DECISION_HEADING)]
    consequences: Option<String>,
    /// Кто решил: human — слова человека, agent — решение агента
    #[arg(long, value_parser = ["human", "agent"], help_heading = DECISION_HEADING)]
    decided_by: Option<String>,
    /// Когда пересмотреть решение
    #[arg(long, help_heading = DECISION_HEADING)]
    revisit_if: Option<String>,
    /// Триггер вспоминания ВИД:ШАБЛОН: file_glob:**/*.sh, command_regex:…, error_regex:…,
    /// keyword:… (можно повторять)
    #[arg(long = "trigger")]
    triggers: Vec<String>,
    /// Тег (можно повторять)
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Файл, о котором запись (путь в проекте; можно повторять): ссылка с хэшем и коммитом
    #[arg(long = "ref", value_name = "PATH")]
    refs: Vec<String>,
    /// Область (монорепозиторий)
    #[arg(long)]
    area: Option<String>,
    /// Ключ идемпотентности
    #[arg(long)]
    key: Option<String>,
}

impl InsightArgs {
    fn fields<'a>(&'a self, kind: Option<&'a str>) -> cmd::insight::Fields<'a> {
        cmd::insight::Fields {
            kind,
            title: &self.title,
            body_file: self.body_file.as_deref(),
            certainty: self.certainty.as_deref(),
            reason: self.reason.as_deref(),
            evidence_file: self.evidence_file.as_deref(),
            // три флага доказательства — только вместе (`requires_all` clap)
            evidence: match (
                &self.evidence_checked,
                &self.evidence_method,
                &self.evidence_result,
            ) {
                (Some(checked), Some(method), Some(result)) => Some(cmd::insight::Evidence {
                    checked,
                    method,
                    result,
                }),
                _ => None,
            },
            decision: cmd::insight::Decision {
                context: self.context.as_deref(),
                options: &self.options,
                chosen: self.chosen.as_deref(),
                rationale: self.rationale.as_deref(),
                consequences: self.consequences.as_deref(),
                decided_by: self.decided_by.as_deref(),
                revisit_if: self.revisit_if.as_deref(),
            },
            triggers: &self.triggers,
            tags: &self.tags,
            refs: &self.refs,
            area: self.area.as_deref(),
            key: self.key.as_deref(),
        }
    }
}

#[derive(Subcommand)]
enum TaskCmd {
    /// Лента задач (по умолчанию open, in_progress, blocked; страница — 200)
    List {
        /// Статусы через запятую: open, in_progress, blocked, done, dropped; all — все статусы
        #[arg(long)]
        status: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// Прямые подзадачи part_of задачи k:`<id>` в порядке шагов; без --status — все статусы
        /// (сервер 0.0.15-m7.2 и новее)
        #[arg(long, value_name = "k:<id>", conflicts_with = "top")]
        parent: Option<String>,
        /// Только верхний уровень — без подзадач part_of (сервер 0.0.15-m7.2 и новее)
        #[arg(long)]
        top: bool,
        #[command(flatten)]
        page: cmd::Paging,
        #[command(flatten)]
        common: Common,
    },
    /// Карточка задачи: статус, шаги, захват, времена, подзадачи, план
    Show {
        /// k:`<id>`
        id: String,
        #[command(flatten)]
        common: Common,
    },
    /// Новая задача (план — из --body-file или stdin)
    // `add` и `create` — скрытые псевдонимы (M8.10 §17.4): агенты пробуют их первыми
    #[command(alias = "add", alias = "create")]
    New {
        #[arg(long)]
        title: String,
        /// Следующий шаг
        #[arg(long, visible_alias = "next-step")]
        next: Option<String>,
        /// Кто ведёт задачу: agent или human
        #[arg(long, value_parser = ["agent", "human"])]
        owner: Option<String>,
        /// Оценка, минут (1–525600) → estimate_min
        #[arg(
            long,
            value_name = "МИН",
            value_parser = clap::value_parser!(u32).range(1..=525_600)
        )]
        estimate: Option<u32>,
        /// Ссылка: PR, коммит, заметка, задача (можно повторять) → links
        #[arg(long = "link", value_name = "L")]
        links: Vec<String>,
        /// Приоритет: low, normal или high (сервер 0.0.12-m6.5 и новее)
        #[arg(long, value_parser = ["low", "normal", "high"])]
        priority: Option<String>,
        /// Файл с планом (иначе stdin)
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Область (монорепозиторий)
        #[arg(long)]
        area: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// Ключ идемпотентности
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Сменить статус (переоткрытие done/dropped в open — с --reason)
    Status {
        /// k:`<id>`
        id: String,
        #[arg(value_parser = ["open", "in_progress", "blocked", "done", "dropped"])]
        status: String,
        /// Следующий шаг
        #[arg(long, visible_alias = "next-step")]
        next: Option<String>,
        /// Что блокирует
        #[arg(long)]
        blocked_by: Option<String>,
        /// Причина (обязательна при переоткрытии)
        #[arg(long)]
        reason: Option<String>,
        /// Полная строка задачи вместо краткого подтверждения
        #[arg(long)]
        verbose: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Захватить задачу сессией агента; занята — код 4
    Claim {
        /// k:`<id>`
        id: String,
        /// Срок захвата, минут
        #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u32).range(1..=1440))]
        ttl: u32,
        #[command(flatten)]
        common: Common,
    },
    /// Снять захват (чужой — только человек в WebUI)
    Release {
        /// k:`<id>`
        id: String,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum QuestionCmd {
    /// Лента вопросов (по умолчанию open; страница — 200)
    List {
        /// Статусы через запятую: open, answered, obsolete
        #[arg(long)]
        status: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        page: cmd::Paging,
        #[command(flatten)]
        common: Common,
    },
    /// Задать вопрос (контекст — из --body-file или stdin); такой вопрос уже есть — код 4
    Ask {
        #[arg(long)]
        title: String,
        /// Вариант ответа key=текст (до 8, повторяемый)
        #[arg(long = "option")]
        options: Vec<String>,
        /// Рекомендуемый вариант (ключ из --option)
        #[arg(long)]
        recommend: Option<String>,
        /// Файл с контекстом (иначе stdin)
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Область (монорепозиторий)
        #[arg(long)]
        area: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// Ключ идемпотентности
        #[arg(long)]
        key: Option<String>,
        /// Записать, даже если такой вопрос уже есть
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Ответить: вопрос становится answered, ответ — решением (human — axiom, agent — hypothesis)
    Answer {
        /// q:`<id>`
        id: String,
        /// Ключ выбранного варианта
        #[arg(long)]
        option: Option<String>,
        /// Свободный текст ответа
        #[arg(long)]
        text: Option<String>,
        /// Чей ответ: human — слова человека, agent — решение агента (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек ответил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        #[command(flatten)]
        common: Common,
    },
}

// Doc-комментарии — справка clap (`zam idea … --help`): `[ideas]` — секция конфигурации
// сервера, а не ссылка rustdoc; текст справки не меняется ради rustdoc.
#[allow(rustdoc::broken_intra_doc_links)]
#[derive(Subcommand)]
enum IdeaCmd {
    /// Лента идей (по умолчанию new, returned, proposed, deferred, accepted; страница — 200)
    List {
        /// Статусы (повторяемый, через запятую): new, returned, proposed, accepted, deferred,
        /// declined, done
        #[arg(long)]
        status: Vec<String>,
        /// Только идеи человека или агента
        #[arg(long, value_parser = ["human", "agent"])]
        origin: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        #[command(flatten)]
        page: cmd::Paging,
        #[command(flatten)]
        common: Common,
    },
    /// Новая идея (замысел — из --body или --file, иначе пустой)
    New {
        /// Заголовок идеи
        title: String,
        /// Замысел текстом
        #[arg(long, conflicts_with = "file")]
        body: Option<String>,
        /// Файл с замыслом (Markdown)
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, value_parser = ["low", "normal", "high"])]
        priority: Option<String>,
        /// Не раньше даты YYYY-MM-DD (позже сегодняшней, UTC)
        #[arg(long)]
        horizon: Option<String>,
        /// Тег (повторяемый)
        #[arg(long)]
        tag: Vec<String>,
        /// Чья идея: human — по словам человека, agent — своя (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        origin: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Очередь разбора: идеи «Непросмотрено» с историей, похожими записями и шагами разбора
    Queue {
        /// Идей в пакете (1–20)
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=20))]
        limit: u32,
        #[command(flatten)]
        common: Common,
    },
    /// Разобрать идею человека (действие агента): в план, на доработку, отклонить или «уже
    /// сделано»; повтор с тем же --key не заводит вторую задачу
    #[command(group(
        clap::ArgGroup::new("outcome")
            .required(true)
            .args(["plan", "ret", "decline", "done"])
    ))]
    Review {
        /// w:`<id>`
        id: String,
        /// В план: новая задача (--task-title, --task-body-file, --task-priority) или уже
        /// открытая задача плана (--task)
        #[arg(long)]
        plan: bool,
        /// На доработку: человек дописывает идею (--missing — что дописать)
        #[arg(long = "return", requires = "missing")]
        ret: bool,
        /// Отклонить: причина — в разборе, прежнее решение — в --similar
        #[arg(long)]
        decline: bool,
        /// Уже сделано: ссылка на сделанное в --basis (c:, commit:, k: задачи done, r:)
        #[arg(long)]
        done: bool,
        /// Файл с разбором для человека (Markdown): что просит идея, что уже есть, решение и
        /// почему (не короче [ideas] review_min_chars сервера)
        #[arg(long)]
        summary_file: PathBuf,
        // «только у исхода» — конфликтом с прочими исходами: `requires` на флаг-bool clap
        // считает выполненным всегда (у флага есть значение по умолчанию `false`)
        /// Что дописать человеку (только у --return, до 2000 символов)
        #[arg(long, conflicts_with_all = ["plan", "decline", "done"])]
        missing: Option<String>,
        /// На что опирался разбор (повторяемый): k:, n:, i:, c:, w:, r:, file:PATH, commit:SHA
        #[arg(long)]
        basis: Vec<String>,
        /// Похожая идея w:`<id>`, в том числе отклонённая (повторяемый)
        #[arg(long)]
        similar: Vec<String>,
        /// Уже открытая задача плана k:`<id>`, которая покрывает идею (только у --plan)
        #[arg(
            long,
            conflicts_with_all = [
                "ret", "decline", "done", "task_title", "task_body_file", "task_priority"
            ]
        )]
        task: Option<String>,
        /// Заголовок новой задачи (иначе заголовок идеи; только у --plan)
        #[arg(long, conflicts_with_all = ["ret", "decline", "done"])]
        task_title: Option<String>,
        /// Файл с планом шагов новой задачи (Markdown; только у --plan)
        #[arg(long, conflicts_with_all = ["ret", "decline", "done"])]
        task_body_file: Option<PathBuf>,
        /// Приоритет новой задачи (иначе приоритет идеи; только у --plan)
        #[arg(
            long,
            value_parser = ["low", "normal", "high"],
            conflicts_with_all = ["ret", "decline", "done"]
        )]
        task_priority: Option<String>,
        /// Ключ идемпотентности этого разбора: повтор после сбоя связи не создаёт вторую задачу
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Предложить идею человеку: вопрос «начать / отложить / отказаться»; у идеи со снятой
    /// задачей — «вернуть / отказаться»
    Propose {
        /// w:`<id>`
        id: String,
        /// Почему сейчас (до 2000 символов); у идеи со снятой задачей обязателен
        #[arg(long)]
        text: Option<String>,
        /// GUID решения будущей задачи
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Вернуть на разбор (решает человек): идея снова ждёт решения, причина обязательна
    Reopen {
        /// w:`<id>`
        id: String,
        /// Почему вернуть (слова человека)
        #[arg(long)]
        reason: String,
        /// Чьё решение: human — слова человека (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек решил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        #[command(flatten)]
        common: Common,
    },
    /// Принять как свою: идея агента становится идеей человека — только по словам человека
    Adopt {
        /// w:`<id>`
        id: String,
        /// Чьё решение: human — слова человека (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек решил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        #[command(flatten)]
        common: Common,
    },
    /// Начать: идея становится задачей (решает человек); уже начата — код 4
    Accept {
        /// w:`<id>`
        id: String,
        /// Чьё решение: human — слова человека (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек решил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        /// GUID решения задачи
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Отложить до даты (без --until — на [ideas] defer_days сервера)
    Defer {
        /// w:`<id>`
        id: String,
        /// Не раньше даты YYYY-MM-DD (позже сегодняшней, UTC)
        #[arg(long)]
        until: Option<String>,
        /// Чьё решение: human — слова человека (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек решил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        #[command(flatten)]
        common: Common,
    },
    /// Отказаться (свою идею агент снимает с --by agent)
    Decline {
        /// w:`<id>`
        id: String,
        /// Причина (до 2000 символов)
        #[arg(long)]
        reason: Option<String>,
        /// Чьё решение: human — слова человека, agent — своя идея агента (агенту обязателен)
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        /// Где человек решил
        #[arg(long, default_value = "cli", value_parser = ["chat", "cli"])]
        channel: String,
        #[command(flatten)]
        common: Common,
    },
}

/// `zam work` (M7.3 §6.3 п. 8).
#[derive(Subcommand)]
enum WorkCmd {
    /// Режимы видов, очередь, последняя ночь, расход токенов модели
    Status {
        #[command(flatten)]
        common: Common,
    },
    /// Пакет внутренней работы для сессии агента (ZAM_SESSION или сессия хуков): захват
    /// старейшей работы; итог — zam work put
    Next {
        /// Вид работы: probes, rules (иначе любой)
        #[arg(long)]
        kind: Option<String>,
        /// Бюджет пакета, токенов (1–20000; по умолчанию 6000)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=20000))]
        budget: Option<u32>,
        #[command(flatten)]
        common: Common,
    },
    /// Итог работы из файла JSON {work: "j:`<id>`", items: […], skip?} той же сессией
    Put {
        /// Файл итога (как data у memory_log kind=work)
        file: PathBuf,
        /// Ключ идемпотентности: повтор с тем же ключом — прежний ответ
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Вернуть захваченную работу в очередь без итога
    Release {
        /// j:`<id>` работы
        work: String,
        #[command(flatten)]
        common: Common,
    },
}

fn work(c: WorkCmd) -> Result<(), CliError> {
    use cmd::work as w;
    match c {
        WorkCmd::Status { common } => w::status(&cmd::connect(&common)?),
        WorkCmd::Next {
            kind,
            budget,
            common,
        } => w::next(&cmd::connect(&common)?, kind.as_deref(), budget),
        WorkCmd::Put { file, key, common } => {
            w::put(&cmd::connect(&common)?, &file, key.as_deref())
        }
        WorkCmd::Release { work, common } => w::release(&cmd::connect(&common)?, &work),
    }
}

/// `zam rules` (M7.3 §6.7 п. 2).
#[derive(Subcommand)]
enum RulesCmd {
    /// Предложить правило для Rules (или с --project — для правил проекта): текст из файла (до
    /// 200 токенов, без URL и блоков кода); принимает или отклоняет человек
    Candidate {
        /// Путь заметки Rules (rules:/<путь> или путь); с --project — solution:/rules/<путь>,
        /// `<GUID>`:/rules/<путь> или путь под rules/
        path: String,
        /// Файл с текстом правила
        #[arg(long)]
        file: PathBuf,
        /// Почему это правило для всех проектов или для этого проекта (20–2000 символов)
        #[arg(long)]
        reason: String,
        /// Ссылка основания (i:`<id>`, n:`<id>`, …); можно несколько раз
        #[arg(long)]
        basis: Vec<String>,
        /// Правило одного проекта: каталог rules/ решения (GUID пути или solution.toml)
        #[arg(long)]
        project: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Свои кандидаты в Rules (без --status — все, кроме отказов исполнителя)
    Candidates {
        /// Статус: proposed, accepted, declined, withdrawn
        #[arg(long)]
        status: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

fn rules(c: RulesCmd) -> Result<(), CliError> {
    use cmd::rules as r;
    match c {
        RulesCmd::Candidate {
            path,
            file,
            reason,
            basis,
            project,
            common,
        } => r::candidate(
            &cmd::connect(&common)?,
            &path,
            &file,
            &reason,
            &basis,
            project,
        ),
        RulesCmd::Candidates { status, common } => {
            r::candidates(&cmd::connect(&common)?, status.as_deref())
        }
    }
}

#[derive(Subcommand)]
enum TeamCmd {
    /// Предложить запись или заметку в общую память команды
    Share {
        /// Источник: i:`<id>`, t:`<id>` или n:`<id>`
        source: String,
        /// Почему знание полезно команде (20–2000 символов)
        #[arg(long)]
        reason: String,
        /// Запись команды, которой источник противоречит (можно повторять)
        #[arg(long)]
        contradicts: Vec<String>,
        /// Запись команды, которую источник замещает
        #[arg(long)]
        supersedes: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Свои предложения в общую память команды
    Proposals {
        #[arg(long)]
        status: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

fn team(c: Option<TeamCmd>, common: Common) -> Result<(), CliError> {
    match c {
        None => cmd::team::status(&cmd::connect(&common)?),
        Some(TeamCmd::Share {
            source,
            reason,
            contradicts,
            supersedes,
            common,
        }) => cmd::team::share(
            &cmd::connect(&common)?,
            &source,
            &reason,
            &contradicts,
            supersedes.as_deref(),
        ),
        Some(TeamCmd::Proposals { status, common }) => {
            cmd::team::proposals(&cmd::connect(&common)?, status.as_deref())
        }
    }
}

#[derive(Subcommand)]
enum InsightCmd {
    /// Лента insight решения (или Knowledge с --global; страница — 50, умолчание сервера)
    List {
        /// Статусы через запятую: active, revisit, superseded, retracted
        #[arg(long)]
        status: Option<String>,
        /// Knowledge вместо решения
        #[arg(long, visible_alias = "knowledge")]
        global: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        page: cmd::Paging,
        #[command(flatten)]
        common: Common,
    },
    /// Карточка insight: статус, связи, триггеры, текст
    Show {
        id: String,
        #[command(flatten)]
        common: Common,
    },
    /// Заменить insight новой записью (старая — superseded, ничего не удаляется)
    Supersede {
        id: String,
        /// Вид (по умолчанию — как у замещаемой)
        #[arg(long, value_parser = ["gotcha", "failure", "discovery", "decision", "experiment", "pattern"])]
        kind: Option<String>,
        /// Ревизия замещаемой записи (If-Match), с которой прочитан текст: метки ‹secret-…› — по
        /// её виду
        #[arg(long)]
        rev: Option<i64>,
        // `Box` — как у `log insight` (clippy `large_enum_variant`)
        #[command(flatten)]
        new: Box<InsightArgs>,
        #[command(flatten)]
        common: Common,
    },
    /// Отозвать insight с причиной (ничего не удаляется)
    Retract {
        id: String,
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        common: Common,
    },
    /// Пометить «пересмотреть при новых идеях»
    Revisit {
        id: String,
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Заменить набор триггеров вспоминания целиком, без замещения записи: --trigger
    /// ВИД:ШАБЛОН (можно повторять) или --clear — снять все
    #[command(group(
        clap::ArgGroup::new("set")
            .required(true)
            .args(["triggers", "clear"])
    ))]
    Triggers {
        id: String,
        /// Триггер ВИД:ШАБЛОН: file_glob:**/*.sh, command_regex:…, error_regex:…, keyword:…
        /// (можно повторять)
        #[arg(long = "trigger")]
        triggers: Vec<String>,
        /// Снять все триггеры
        #[arg(long, conflicts_with = "triggers")]
        clear: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Сменить эпистемический статус (обычный токен): axiom (только по прямому указанию
    /// пользователя), theorem (с --evidence-file), hypothesis или none; причина обязательна
    Certify {
        id: String,
        #[arg(value_parser = ["axiom", "theorem", "hypothesis", "none"])]
        certainty: String,
        #[arg(long)]
        reason: String,
        /// JSON-файл доказательства {checked, method, result} → data.evidence
        #[arg(long)]
        evidence_file: Option<PathBuf>,
        #[command(flatten)]
        common: Common,
    },
    /// Оценить полезность записи: useful или useless (показы и оценки — в `insight show`)
    Feedback {
        id: String,
        #[arg(value_parser = ["useful", "useless"])]
        value: String,
        /// Сессия агента (session_id)
        #[arg(long)]
        session: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Дописать к тексту записи (из --body-file или stdin); у идеи `--by human` — слова
    /// человека из чата: возвращённая идея снова идёт на разбор
    Append {
        id: String,
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Чья дописка идеи: human — слова человека, agent — своя (по умолчанию); только у идеи
        #[arg(long, value_parser = ["human", "agent"])]
        by: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum ReleaseCmd {
    /// Добавить релиз
    Add {
        version: String,
        /// Дата YYYY-MM-DD (по умолчанию сегодня, UTC)
        #[arg(long)]
        date: Option<String>,
        /// Git-тег релиза
        #[arg(long)]
        tag: Option<String>,
        /// Файл с описанием релиза
        #[arg(long)]
        notes_file: Option<PathBuf>,
        /// Собрать коммиты из git: FROM..TO (без диапазона — от предыдущего тега до HEAD)
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        from_git: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        /// Ключ идемпотентности
        #[arg(long)]
        key: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Сравнить релиз с предыдущим или указанным: changelog, описание, коммиты
    Compare {
        /// Версия или id релиза
        release: String,
        /// С чем сравнивать: prev (по умолчанию), версия или id
        #[arg(long = "with")]
        with: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Релизы решения, новые первыми: id, версия, дата, тег, число коммитов
    ///
    /// Лента читается целиком и сортируется по дате релиза: --limit N — N новейших (по умолчанию
    /// 50), а не страница сервера; --all — все релизы.
    #[command(
        mut_arg("limit", |a| a.help("Новейших релизов по дате, 1–200 (по умолчанию 50; все — --all)")),
        mut_arg("all", |a| a.help("Все релизы решения"))
    )]
    List {
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        page: cmd::Paging,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum ChangesCmd {
    /// Сбросить буфер: записи changelog с выпуска — раздел `[Unreleased]` (Keep a Changelog) и
    /// документы к пересмотру
    ///
    /// В ключевой точке (выпуск, слияние ветки, конец этапа, просьба человека): текст записей
    /// дословно, без модели. Без --write — Markdown в stdout; с --write — вставка в
    /// `## [Unreleased]` журнала (повторный запуск записи не дублирует: метка
    /// `<!-- zam:c:<id> -->`).
    Flush {
        /// С какой точки: версия релиза решения, git-тег, дата YYYY-MM-DD или RFC 3339, all (по
        /// умолчанию — последний релиз решения, релизов нет — весь журнал)
        #[arg(long)]
        since: Option<String>,
        /// Внести раздел в журнал изменений (без пути — CHANGELOG.md в корне проекта)
        #[arg(long, value_name = "ФАЙЛ", num_args = 0..=1, default_missing_value = "")]
        write: Option<String>,
        /// Показать и записи, уже внесённые в журнал (их долг документации — снова)
        #[arg(long)]
        all_entries: bool,
        /// Без раздела «Документы к пересмотру»
        #[arg(long)]
        no_docs: bool,
        /// Документы к пересмотру — и записи своего времени (имя с даты или номера NNNN-,
        /// CHANGELOG, HISTORY, NEWS, RELEASES)
        #[arg(long, conflicts_with = "no_docs")]
        all_docs: bool,
        /// GUID решения (иначе agent_solution_id из solution.toml)
        #[arg(long)]
        solution: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

/// Область Vault и подключение.
#[derive(clap::Args)]
struct VaultOpts {
    /// Личный Vault (Knowledge, для всех проектов) вместо Vault решения
    #[arg(long, visible_alias = "knowledge")]
    global: bool,
    /// GUID решения (иначе agent_solution_id из solution.toml)
    #[arg(long, conflicts_with = "global")]
    solution: Option<String>,
    #[command(flatten)]
    common: Common,
}

impl VaultOpts {
    fn area(&self) -> cmd::vault::Area<'_> {
        cmd::vault::Area {
            global: self.global,
            solution: self.solution.as_deref(),
        }
    }
}

// Doc-комментарии — справка clap (`zam cache … --help`): `ID[#СЕКЦИЯ][@REV]` — синтаксис
// командной строки, а не ссылка rustdoc; текст справки не меняется ради rustdoc.
#[allow(rustdoc::broken_intra_doc_links)]
#[derive(Subcommand)]
enum CacheCmd {
    /// Сохранить выжимку (текст — из --file или stdin); печатает c_`<id>`
    Put {
        /// Запрос, на который отвечает выжимка
        #[arg(long)]
        query: String,
        /// Источники через запятую: ID[#СЕКЦИЯ][@REV] (n:/i:/c:/r:/t:/k:/q:, голый id
        /// или space:/путь)
        #[arg(long, required = true)]
        sources: Vec<String>,
        /// Сразу превратить: note:<путь> или insight:<вид>
        #[arg(long)]
        promote: Option<String>,
        /// GUID решения (иначе agent_solution_id из solution.toml, без него — Knowledge)
        #[arg(long)]
        solution: Option<String>,
        /// Файл с выжимкой (иначе stdin)
        #[arg(long)]
        file: Option<PathBuf>,
        #[command(flatten)]
        common: Common,
    },
    /// Выжимки: c_`<id>`, состояние, дата, запрос
    List {
        /// Подстрока запроса
        #[arg(long)]
        q: Option<String>,
        #[arg(long, value_parser = ["valid", "stale"])]
        state: Option<String>,
        /// GUID решения: выжимки решения (общие)
        #[arg(long)]
        solution: Option<String>,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=500))]
        limit: Option<u32>,
        #[command(flatten)]
        common: Common,
    },
    /// Карточка выжимки: источники (изменившиеся — с причиной) и текст
    Show {
        id: String,
        #[command(flatten)]
        common: Common,
    },
    /// Удалить выжимку (мягко)
    Rm {
        id: String,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum AgentMemoryCmd {
    /// Перенести записи встроенной памяти агентов проекта в решение (тип user — в Knowledge) с
    /// проверкой дублей и похожих: возможные дубли не переносятся, а показываются с найденным;
    /// файлы агента не меняются, память не выключается (это делает zam init)
    Import {
        /// Только этот агент
        #[arg(long, value_parser = cmd::agent_memory::agent_parser())]
        agent: Option<String>,
        /// Показать, что будет перенесено, возможные дубли и дубли, без записи
        #[arg(long)]
        dry_run: bool,
        /// Перенести и записи с похожими в памяти (возможные дубли)
        #[arg(long)]
        include_similar: bool,
        /// Порог сходства для «возможного дубля», 0.5–1 (по умолчанию — порог сервера)
        #[arg(long, value_name = "ПОРОГ")]
        min_score: Option<f32>,
        #[command(flatten)]
        common: Common,
    },
    /// Встроенная память агентов проекта: где лежит, сколько перенесено, выключена ли (без
    /// сервера)
    Status {
        /// Только этот агент
        #[arg(long, value_parser = cmd::agent_memory::agent_parser())]
        agent: Option<String>,
        /// Вывод в JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum CheckCmd {
    /// Последний прогон и вердикт, пробы, выключатели ночной проверки
    Status {
        #[command(flatten)]
        common: Common,
    },
    /// Вердикт, метрики к медиане базы, тренд, проваленные пробы с советами (--json — ответ
    /// сервера)
    Report {
        #[command(flatten)]
        common: Common,
    },
    /// Ручной прогон проверки (ночная настройка его не выключает); ждёт конца
    Run {
        /// Не ждать конца прогона
        #[arg(long)]
        no_wait: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Набор проб: список, ручная проба, снятие (снимает только человек)
    Probes {
        #[command(subcommand)]
        cmd: ProbesCmd,
    },
}

#[derive(Subcommand)]
enum ProbesCmd {
    /// Пробы строками: x:`<id>`, вид/часть, статус, вопрос, цели (--json — ответ сервера)
    List {
        #[arg(long, value_parser = ["probe", "cache", "negative", "manual"])]
        kind: Option<String>,
        #[arg(long, value_parser = ["active", "retired"])]
        status: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Ручная проба — вопрос, который память должна находить; печатает x:`<id>`
    Add {
        /// Вопрос (как спросил бы человек)
        question: String,
        /// Цель — ссылка живой записи (n:`<id>` заметки, i:`<id>` insight, t:`<id>` термина …);
        /// флаг повторяется
        #[arg(long = "target", required = true)]
        targets: Vec<String>,
        /// Пространство пробы: knowledge, rules или GUID решения (по умолчанию — цели)
        #[arg(long)]
        space: Option<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Снять пробу x:`<id>` с причиной — только человек (WebUI «Проверка памяти»); агентский
    /// токен — 403
    Retire {
        /// Проба x:`<id>`
        id: String,
        /// Причина, 3–500 символов
        #[arg(long, required = true)]
        reason: String,
        #[command(flatten)]
        common: Common,
    },
}

fn check(c: CheckCmd) -> Result<(), CliError> {
    match c {
        CheckCmd::Status { common } => cmd::check::status(&cmd::connect(&common)?),
        CheckCmd::Report { common } => cmd::check::report(&cmd::connect(&common)?),
        CheckCmd::Run { no_wait, common } => cmd::check::run(&cmd::connect(&common)?, !no_wait),
        CheckCmd::Probes { cmd: p } => match p {
            ProbesCmd::List {
                kind,
                status,
                common,
            } => {
                cmd::check::probes_list(&cmd::connect(&common)?, kind.as_deref(), status.as_deref())
            }
            ProbesCmd::Add {
                question,
                targets,
                space,
                common,
            } => cmd::check::probes_add(
                &cmd::connect(&common)?,
                &question,
                &targets,
                space.as_deref(),
            ),
            ProbesCmd::Retire { id, reason, common } => {
                cmd::check::probes_retire(&cmd::connect(&common)?, &id, &reason)
            }
        },
    }
}

#[derive(Subcommand)]
enum SessionsCmd {
    /// Таблица «событие · вызовов · токенов · уже выдавалось»: сессия по id, сумма по --last N;
    /// без них — сессия агента (ZAM_SESSION, сессия хуков) или последняя; --unattributed —
    /// выдача без сессии
    Tokens {
        /// Id сессии
        id: Option<String>,
        /// Сумма по N последним сессиям (свежие первыми)
        #[arg(long, conflicts_with = "id", value_parser = clap::value_parser!(u32).range(1..=500))]
        last: Option<u32>,
        /// Отдельно контрольная группа A/B (holdout) и остальные
        #[arg(long)]
        by_holdout: bool,
        /// Вместе с субагентами сессии (не с --last)
        #[arg(long, conflicts_with = "last")]
        subagents: bool,
        /// Выдача без сессии (MCP по HTTP без привязки к сессии агента): сутки · событие ·
        /// вызовов · токенов
        #[arg(long, conflicts_with_all = ["id", "last", "by_holdout", "subagents"])]
        unattributed: bool,
        /// Окно --unattributed, суток UTC (по умолчанию 30)
        #[arg(long, requires = "unattributed", value_parser = clap::value_parser!(u32).range(1..=366))]
        days: Option<u32>,
        #[command(flatten)]
        common: Common,
    },
    /// Снимок сессии из журнала агента (запросы, файлы, команды, хвост конспекта — после
    /// маскировки секретов): для агентов без хуков и ручного снимка
    Snapshot {
        /// Журнал агента (Claude Code — ~/.claude/projects/…/`<uuid>`.jsonl, Codex — rollout-*.jsonl,
        /// Kimi Code — ~/.kimi-code/sessions/…/agents/main/wire.jsonl)
        #[arg(long)]
        transcript: PathBuf,
        /// Формат журнала: claude | codex | kimi (иначе — по первой строке)
        #[arg(long)]
        format: Option<String>,
        /// Id сессии (иначе ZAM_SESSION_ID, иначе id из журнала)
        #[arg(long)]
        session: Option<String>,
        /// Хвост журнала, КиБ (64–16384; иначе hooks.snapshot_tail_kb, 2048): длинный журнал —
        /// больше хвоста
        #[arg(long, value_parser = clap::value_parser!(u32).range(64..=16384))]
        tail_kb: Option<u32>,
        #[command(flatten)]
        common: Common,
    },
    /// Снимок сессии с сервера: время, повод, итог субагента (у его сессии), конспект, запросы,
    /// файлы и команды (после маскировки секретов); --json — ответ как есть
    Show {
        /// Id сессии (сессия субагента — <сессия>:<agent_id>)
        id: String,
        #[command(flatten)]
        common: Common,
    },
}

fn sessions(c: SessionsCmd) -> Result<(), CliError> {
    use cmd::sessions::{Pick, UNATTRIBUTED_DAYS, tokens, unattributed as without_session};
    match c {
        SessionsCmd::Tokens {
            id,
            last,
            by_holdout,
            subagents,
            unattributed,
            days,
            common,
        } => {
            let ctx = cmd::connect(&common)?;
            if unattributed {
                return without_session(&ctx, days.unwrap_or(UNATTRIBUTED_DAYS));
            }
            let pick = match (id.as_deref(), last) {
                (Some(id), _) => Pick::Id(id),
                (None, Some(n)) => Pick::Last(n),
                (None, None) => Pick::Current,
            };
            tokens(&ctx, &pick, by_holdout, subagents)
        }
        SessionsCmd::Snapshot {
            transcript,
            format,
            session,
            tail_kb,
            common,
        } => cmd::session_snapshot::run(
            &common,
            &transcript,
            format.as_deref(),
            session.as_deref(),
            tail_kb,
        ),
        SessionsCmd::Show { id, common } => cmd::session_snapshot::show(&common, &id),
    }
}

fn cache(c: CacheCmd) -> Result<(), CliError> {
    use cmd::cache as k;
    match c {
        CacheCmd::Put {
            query,
            sources,
            promote,
            solution,
            file,
            common,
        } => k::put(
            &cmd::connect(&common)?,
            &k::PutOpts {
                query: &query,
                sources: &sources,
                promote: promote.as_deref(),
                solution: solution.as_deref(),
                file: file.as_deref(),
            },
        ),
        CacheCmd::List {
            q,
            state,
            solution,
            limit,
            common,
        } => k::list(
            &cmd::connect(&common)?,
            &k::ListOpts {
                q: q.as_deref(),
                state: state.as_deref(),
                solution: solution.as_deref(),
                limit,
            },
        ),
        CacheCmd::Show { id, common } => k::show(&cmd::connect(&common)?, &id),
        CacheCmd::Rm { id, common } => k::remove(&cmd::connect(&common)?, &id),
    }
}

/// Команда разбирается один раз за запуск: размер варианта `Set` не важен.
#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum VaultCmd {
    /// Записи без значений: имя, тип, пользователь или адрес, id
    List {
        /// Поиск по имени, url и описанию
        #[arg(long = "q")]
        q: Option<String>,
        #[command(flatten)]
        opts: VaultOpts,
    },
    /// Значение записи в stdout (раскрытие пишется в аудит)
    Get {
        name: String,
        /// Без перевода строки в конце
        #[arg(long)]
        raw: bool,
        #[command(flatten)]
        opts: VaultOpts,
    },
    /// Записать значение из stdin или скрытого ввода с терминала (не из аргументов)
    #[command(visible_alias = "add")]
    Set {
        /// Имя записи (или `--title`)
        name: Option<String>,
        /// Имя записи (вместо позиционного)
        #[arg(long)]
        title: Option<String>,
        /// Тип: password, token, ssh_key, connection_string, url, repo, note, host, environment
        #[arg(long = "type", value_parser = ["password", "token", "ssh_key", "connection_string", "url", "repo", "note", "host", "environment"])]
        kind: String,
        /// Назначение (data.purpose, до 500 символов)
        #[arg(long)]
        purpose: Option<String>,
        /// Адрес (data.address, до 500 символов)
        #[arg(long)]
        address: Option<String>,
        /// Ограничения (data.limits, до 1000 символов)
        #[arg(long)]
        limits: Option<String>,
        /// Заметки (data.notes, до 2000 символов)
        #[arg(long)]
        notes: Option<String>,
        /// Значение из stdin; у host и environment без флага значение не читается
        #[arg(long)]
        secret_stdin: bool,
        /// Имя пользователя (data.username)
        #[arg(long)]
        username: Option<String>,
        /// Адрес ресурса (data.url; `--url` — адрес сервера zam)
        #[arg(long = "link", value_name = "URL")]
        link: Option<String>,
        /// Описание (data.description)
        #[arg(long)]
        description: Option<String>,
        #[command(flatten)]
        opts: VaultOpts,
    },
    /// Удалить запись (мягко: ревизии и аудит остаются, имя освобождается)
    #[command(visible_alias = "delete")]
    Rm {
        name: String,
        #[command(flatten)]
        opts: VaultOpts,
    },
    /// Переименовать запись: новая ревизия с If-Match; имя занято — код 4
    Rename {
        name: String,
        /// Новое имя (в той же области)
        new_name: String,
        #[command(flatten)]
        opts: VaultOpts,
    },
    /// Перенести запись в другую область: новая ревизия, id и история те же
    ///
    /// Где искать запись — --global или --solution, как у остальных команд Vault.
    Mv {
        name: String,
        /// Куда: global (личный Vault), solution (решение из solution.toml) или GUID решения
        #[arg(long)]
        to: String,
        #[command(flatten)]
        opts: VaultOpts,
    },
}

fn vault(c: VaultCmd) -> Result<(), CliError> {
    use cmd::vault as v;
    match c {
        VaultCmd::List { q, opts } => {
            v::list(&cmd::connect(&opts.common)?, &opts.area(), q.as_deref())
        }
        VaultCmd::Get { name, raw, opts } => {
            v::get(&cmd::connect(&opts.common)?, &opts.area(), &name, raw)
        }
        VaultCmd::Set {
            name,
            title,
            kind,
            purpose,
            address,
            limits,
            notes,
            secret_stdin,
            username,
            link,
            description,
            opts,
        } => {
            let name = title
                .or(name)
                .ok_or_else(|| CliError::input("укажите имя записи: позиционно или `--title`"))?;
            let s = v::Set {
                name: &name,
                kind: &kind,
                username: username.as_deref(),
                url: link.as_deref(),
                description: description.as_deref(),
                purpose: purpose.as_deref(),
                address: address.as_deref(),
                limits: limits.as_deref(),
                notes: notes.as_deref(),
                secret_stdin,
            };
            v::set(&cmd::connect(&opts.common)?, &opts.area(), &s)
        }
        VaultCmd::Rm { name, opts } => v::remove(&cmd::connect(&opts.common)?, &opts.area(), &name),
        VaultCmd::Rename {
            name,
            new_name,
            opts,
        } => v::rename(&cmd::connect(&opts.common)?, &opts.area(), &name, &new_name),
        VaultCmd::Mv { name, to, opts } => {
            v::mv(&cmd::connect(&opts.common)?, &opts.area(), &name, &to)
        }
    }
}

#[derive(Subcommand)]
enum SolutionCmd {
    /// Доступ других пользователей к решению (владелец или администратор)
    Access {
        #[command(subcommand)]
        cmd: AccessCmd,
    },
    /// Переименовать решение (владелец или администратор)
    Rename {
        /// Новое имя (1-128 символов)
        name: String,
        #[command(flatten)]
        opts: AccessOpts,
    },
}

/// Решение и подключение для команд доступа.
#[derive(clap::Args)]
struct AccessOpts {
    /// GUID решения (иначе agent_solution_id из solution.toml)
    #[arg(long)]
    solution: Option<String>,
    #[command(flatten)]
    common: Common,
}

#[derive(Subcommand)]
enum AccessCmd {
    /// Все запросы и участники
    List {
        #[command(flatten)]
        opts: AccessOpts,
    },
    /// Ожидающие подтверждения запросы
    Requests {
        #[command(flatten)]
        opts: AccessOpts,
    },
    /// Одобрить запрос (по умолчанию rw) или сменить режим участника
    Approve {
        /// Пользователь: имя или id
        user: String,
        /// Только чтение
        #[arg(long)]
        ro: bool,
        #[command(flatten)]
        opts: AccessOpts,
    },
    /// Сменить режим одобренного участника (отозванного и отклонённого не одобряет)
    Mode {
        /// Пользователь: имя или id
        user: String,
        /// Режим: rw — запись, ro — только чтение
        #[arg(value_parser = ["rw", "ro"])]
        access: String,
        #[command(flatten)]
        opts: AccessOpts,
    },
    /// Отклонить ожидающий запрос
    Reject {
        /// Пользователь: имя или id
        user: String,
        /// Причина
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        opts: AccessOpts,
    },
    /// Отозвать доступ участника (действует со следующего запроса)
    Revoke {
        /// Пользователь: имя или id
        user: String,
        #[command(flatten)]
        opts: AccessOpts,
    },
}

impl AccessCmd {
    fn split(self) -> (cmd::solution::Action, AccessOpts) {
        use cmd::solution::Action;
        match self {
            AccessCmd::List { opts } => (Action::List, opts),
            AccessCmd::Requests { opts } => (Action::Requests, opts),
            AccessCmd::Approve { user, ro, opts } => (Action::Approve { user, ro }, opts),
            AccessCmd::Mode { user, access, opts } => (
                Action::Mode {
                    user,
                    ro: access == "ro",
                },
                opts,
            ),
            AccessCmd::Reject { user, reason, opts } => (Action::Reject { user, reason }, opts),
            AccessCmd::Revoke { user, opts } => (Action::Revoke { user }, opts),
        }
    }
}

#[path = "../../cli_help.rs"]
mod cli_help;

fn default_language() -> &'static str {
    if cli_help::russian() { "ru" } else { "en" }
}

fn main() -> ExitCode {
    use clap::{CommandFactory, FromArgMatches};
    let started = std::time::Instant::now();
    let cli = match cli_help::localized(Cli::command())
        .try_get_matches()
        .and_then(|mut args| Cli::from_arg_matches_mut(&mut args))
    {
        Ok(c) => c,
        Err(e) => {
            // `zam task set|update` — не псевдонимы (неоднозначны): подсказка вместо разбора
            // clap, код — как у прочих ошибок аргументов (M8.10 §17.4)
            let args: Vec<String> = std::env::args().collect();
            if let Some(hint) = task_cmd_hint(&args) {
                eprintln!("{hint}");
                return ExitCode::from(EXIT_INPUT);
            }
            // --help и --version — успех; ошибка аргументов — неверный ввод (6), не 2;
            // у `zam hook …` — всегда 0: хук не блокирует агента (§10.3)
            let _ = e.print();
            let hook = std::env::args().nth(1).as_deref() == Some("hook");
            return ExitCode::from(if e.use_stderr() && !hook {
                EXIT_INPUT
            } else {
                0
            });
        }
    };
    if let Cmd::Hook { kind, agent } = &cli.cmd {
        return ExitCode::from(cmd::hook::run(*kind, *agent, started));
    }
    // посредник памяти (M9.1 §9.4): аварийный возврат агентов на прямой путь — перед командой
    // человека (у хуков — своя проверка с заметкой человеку; служебные запуски — без него,
    // решение контроллера M9.1); одна строка в stderr
    if human_command(&cli.cmd)
        && let Some(note) = cmd::proxy::emergency_note(&cmd::home_dir())
    {
        eprintln!("{note}");
    }
    if let Cmd::Status { common } = &cli.cmd {
        let flags = Flags {
            url: common.url.clone(),
            token: common.token.clone(),
        };
        return ExitCode::from(cmd::status::run(flags, common.json));
    }
    match dispatch(cli.cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.msg.is_empty() {
                eprintln!("{e}");
            }
            ExitCode::from(e.code)
        }
    }
}

/// Команда человека (M9.1 §9.4, решение контроллера M9.1): перед ней — аварийный возврат
/// посредника памяти. Служебные запуски — без него: хуки (своя проверка), `zam mcp`, `zam proxy
/// serve` и `zam proxy run`, фоновые режимы (`--background`) — их stderr человек не видит.
/// `zam status` и `zam proxy status` состояние только показывают, возврат не делают (решение
/// контроллера M9.1, задача 11).
fn human_command(c: &Cmd) -> bool {
    use cmd::code::CodeCmd;
    use cmd::proxy::ProxyCmd;
    !matches!(
        c,
        Cmd::Hook { .. }
            | Cmd::Mcp { .. }
            | Cmd::Update {
                background: true,
                ..
            }
            | Cmd::Code {
                cmd: CodeCmd::Sync {
                    background: true,
                    ..
                }
            }
            | Cmd::Proxy {
                cmd: ProxyCmd::Serve { .. } | ProxyCmd::Run { .. } | ProxyCmd::Status { .. }
            }
            | Cmd::Status { .. }
    )
}

/// Подсказка к несуществующим `zam task set` и `zam task update` (M8.10 §17.4): агенты пробуют
/// их для статуса и шага. Не псевдонимы — неоднозначны (статус, шаг, захват). Код выхода —
/// [`EXIT_INPUT`], как у прочих ошибок аргументов, а не 2 по спецификации: 2 в `zam` — «сервер
/// недоступен», на коды опираются агенты **[решение исполнителя M8.10]**. Только у подкоманды
/// `task` — первого аргумента (глобальных флагов у `zam` нет): `zam search task update` с ошибкой
/// разбора по иной причине подсказки не получает (правка рецензии T13а, Minor A2).
fn task_cmd_hint(args: &[String]) -> Option<String> {
    task_cmd_hint_in(args, cli_help::russian())
}

fn task_cmd_hint_in(args: &[String], ru: bool) -> Option<String> {
    if args.get(1).map(String::as_str) != Some("task") {
        return None;
    }
    let sub = args.get(2)?;
    ["set", "update"].contains(&sub.as_str()).then(|| {
        cmd::localized!(ru,
            "Unknown command zam task {sub}. Use zam task status <k:id> <status> [--next-step …] to update a task or zam task new to create one.",
            "zam task {sub}: нет такой команды — статус и следующий шаг: zam task status <k:id> \
             <статус> [--next-step …]; новая задача — zam task new"
        )
    })
}

fn task(c: TaskCmd) -> Result<(), CliError> {
    use cmd::task as t;
    match c {
        TaskCmd::List {
            status,
            global,
            solution,
            parent,
            top,
            page,
            common,
        } => t::list(
            &cmd::connect(&common)?,
            status.as_deref(),
            global,
            solution.as_deref(),
            page,
            t::Subtasks {
                parent: parent.as_deref(),
                top,
            },
        ),
        TaskCmd::Show { id, common } => t::show(&cmd::connect(&common)?, &id),
        TaskCmd::New {
            title,
            next,
            owner,
            estimate,
            links,
            priority,
            body_file,
            area,
            global,
            solution,
            key,
            common,
        } => t::new(
            &cmd::connect(&common)?,
            &t::New {
                title: &title,
                next: next.as_deref(),
                owner: owner.as_deref(),
                estimate,
                links: &links,
                priority: priority.as_deref(),
                body_file: body_file.as_deref(),
                area: area.as_deref(),
                global,
                solution: solution.as_deref(),
                key: key.as_deref(),
            },
        ),
        TaskCmd::Status {
            id,
            status,
            next,
            blocked_by,
            reason,
            verbose,
            common,
        } => t::status(
            &cmd::connect(&common)?,
            &id,
            &status,
            next.as_deref(),
            blocked_by.as_deref(),
            reason.as_deref(),
            verbose,
        ),
        TaskCmd::Claim { id, ttl, common } => t::claim(&cmd::connect(&common)?, &id, ttl),
        TaskCmd::Release { id, common } => t::release(&cmd::connect(&common)?, &id),
    }
}

fn question(c: QuestionCmd) -> Result<(), CliError> {
    use cmd::question as q;
    match c {
        QuestionCmd::List {
            status,
            global,
            solution,
            page,
            common,
        } => q::list(
            &cmd::connect(&common)?,
            status.as_deref(),
            global,
            solution.as_deref(),
            page,
        ),
        QuestionCmd::Ask {
            title,
            options,
            recommend,
            body_file,
            area,
            global,
            solution,
            key,
            force,
            common,
        } => q::ask(
            &cmd::connect(&common)?,
            &q::Ask {
                title: &title,
                options: &options,
                recommend: recommend.as_deref(),
                body_file: body_file.as_deref(),
                area: area.as_deref(),
                global,
                solution: solution.as_deref(),
                key: key.as_deref(),
                force,
            },
        ),
        QuestionCmd::Answer {
            id,
            option,
            text,
            by,
            channel,
            common,
        } => {
            // без `--by` у агента — код 6 до подключения к серверу
            let by = q::answer_by(by.as_deref())?;
            q::answer(
                &cmd::connect(&common)?,
                &id,
                option.as_deref(),
                text.as_deref(),
                &channel,
                by,
            )
        }
    }
}

fn idea(c: IdeaCmd) -> Result<(), CliError> {
    use cmd::idea as w;
    use cmd::question::{agent_env, resolve_human_agent};
    // `--by` и `--origin` разрешаются до подключения: агенту без флага — код 6 без запроса
    let by = |b: Option<String>| -> Result<String, CliError> {
        resolve_human_agent(b.as_deref(), "--by", agent_env()).map(str::to_string)
    };
    match c {
        IdeaCmd::List {
            status,
            origin,
            global,
            page,
            common,
        } => w::list(
            &cmd::connect(&common)?,
            &w::List {
                status: &status,
                origin: origin.as_deref(),
                global,
                page,
            },
        ),
        IdeaCmd::New {
            title,
            body,
            file,
            priority,
            horizon,
            tag,
            origin,
            global,
            common,
        } => {
            let origin = resolve_human_agent(origin.as_deref(), "--origin", agent_env())?;
            w::new(
                &cmd::connect(&common)?,
                &w::New {
                    title: &title,
                    body: body.as_deref(),
                    file: file.as_deref(),
                    priority: priority.as_deref(),
                    horizon: horizon.as_deref(),
                    tags: &tag,
                    global,
                },
                origin,
            )
        }
        IdeaCmd::Queue { limit, common } => w::queue(&cmd::connect(&common)?, limit),
        // разбор — всегда действие агента: `--by` нет и под агентом (M6.5 §5)
        IdeaCmd::Review {
            id,
            plan,
            ret,
            decline,
            done,
            summary_file,
            missing,
            basis,
            similar,
            task,
            task_title,
            task_body_file,
            task_priority,
            key,
            common,
        } => {
            // ровно один исход — обязательная взаимоисключающая группа clap `outcome`
            let outcome = match (plan, ret, decline, done) {
                (true, false, false, false) => "plan",
                (false, true, false, false) => "return",
                (false, false, true, false) => "decline",
                (false, false, false, true) => "done",
                _ => unreachable!("группа clap `outcome`: ровно один исход"),
            };
            w::review(
                &cmd::connect(&common)?,
                w::ReviewOpts {
                    id,
                    outcome,
                    summary_file,
                    missing,
                    basis,
                    similar,
                    task,
                    task_title,
                    task_body_file,
                    task_priority,
                    key,
                },
            )
        }
        IdeaCmd::Propose {
            id,
            text,
            space,
            common,
        } => w::propose(
            &cmd::connect(&common)?,
            &id,
            text.as_deref(),
            space.as_deref(),
        ),
        IdeaCmd::Accept {
            id,
            by: b,
            channel,
            space,
            common,
        } => {
            let b = by(b)?;
            let o = w::DecideOpts {
                id: &id,
                by: &b,
                channel: &channel,
                space: space.as_deref(),
                until: None,
                reason: None,
            };
            w::decide(&cmd::connect(&common)?, "accept", o)
        }
        IdeaCmd::Defer {
            id,
            until,
            by: b,
            channel,
            common,
        } => {
            let b = by(b)?;
            let o = w::DecideOpts {
                id: &id,
                by: &b,
                channel: &channel,
                space: None,
                until: until.as_deref(),
                reason: None,
            };
            w::decide(&cmd::connect(&common)?, "defer", o)
        }
        IdeaCmd::Reopen {
            id,
            reason,
            by: b,
            channel,
            common,
        } => {
            let b = by(b)?;
            let o = w::DecideOpts {
                id: &id,
                by: &b,
                channel: &channel,
                space: None,
                until: None,
                reason: Some(reason.as_str()),
            };
            w::decide(&cmd::connect(&common)?, "reopen", o)
        }
        IdeaCmd::Adopt {
            id,
            by: b,
            channel,
            common,
        } => {
            let b = by(b)?;
            w::adopt(&cmd::connect(&common)?, &id, &b, &channel)
        }
        IdeaCmd::Decline {
            id,
            reason,
            by: b,
            channel,
            common,
        } => {
            let b = by(b)?;
            let o = w::DecideOpts {
                id: &id,
                by: &b,
                channel: &channel,
                space: None,
                until: None,
                reason: reason.as_deref(),
            };
            w::decide(&cmd::connect(&common)?, "decline", o)
        }
    }
}

fn insight(c: InsightCmd) -> Result<(), CliError> {
    use cmd::insight as i;
    match c {
        InsightCmd::List {
            status,
            global,
            solution,
            page,
            common,
        } => i::list(
            &cmd::connect(&common)?,
            status.as_deref(),
            global,
            solution.as_deref(),
            page,
        ),
        InsightCmd::Show { id, common } => i::show(&cmd::connect(&common)?, &id),
        InsightCmd::Supersede {
            id,
            kind,
            rev,
            new,
            common,
        } => i::supersede(
            &cmd::connect(&common)?,
            &id,
            &new.fields(kind.as_deref()),
            rev,
        ),
        InsightCmd::Retract { id, reason, common } => {
            i::retract(&cmd::connect(&common)?, &id, &reason)
        }
        InsightCmd::Revisit { id, reason, common } => {
            i::revisit(&cmd::connect(&common)?, &id, reason.as_deref())
        }
        // `--clear` — пустой набор: группа `set` требует одно из двух, вместе они — конфликт
        InsightCmd::Triggers {
            id,
            triggers,
            common,
            ..
        } => i::triggers(&cmd::connect(&common)?, &id, &triggers),
        InsightCmd::Append {
            id,
            body_file,
            by,
            common,
        } => i::append(
            &cmd::connect(&common)?,
            &id,
            body_file.as_deref(),
            by.as_deref(),
        ),
        InsightCmd::Feedback {
            id,
            value,
            session,
            common,
        } => i::feedback(&cmd::connect(&common)?, &id, &value, session.as_deref()),
        InsightCmd::Certify {
            id,
            certainty,
            reason,
            evidence_file,
            common,
        } => i::certify(
            &cmd::connect(&common)?,
            &id,
            &certainty,
            &reason,
            evidence_file.as_deref(),
        ),
    }
}

fn dispatch(c: Cmd) -> Result<(), CliError> {
    match c {
        Cmd::Status { .. } | Cmd::Hook { .. } => unreachable!("обработан в main"),
        Cmd::Triggers {
            cmd: TriggersCmd::Sync { common },
        } => cmd::hook::cache::sync(&cmd::connect(&common)?),
        Cmd::Code { cmd } => cmd::code::run(cmd),
        Cmd::Proxy { cmd } => cmd::proxy::run(cmd),
        Cmd::Usage {
            agent,
            days,
            by,
            common,
        } => cmd::usage::run(&cmd::connect(&common)?, agent.as_deref(), days, by),
        Cmd::Refs {
            cmd:
                RefsCmd::Check {
                    since,
                    solution,
                    common,
                },
        } => cmd::refs::check(
            &cmd::connect(&common)?,
            since.as_deref(),
            solution.as_deref(),
        ),
        Cmd::Refs {
            cmd:
                RefsCmd::Verify {
                    paths,
                    solution,
                    common,
                },
        } => cmd::refs::verify(&cmd::connect(&common)?, &paths, solution.as_deref()),
        Cmd::Init {
            name,
            id,
            url,
            token,
            agent,
            no_hooks,
            no_mcp,
            yes,
            lang,
            url_to,
            block_to,
            exclude_local,
            compact,
            keep_agent_memory,
            proxy,
        } => cmd::init::run(cmd::init::Opts {
            name,
            id,
            url,
            token,
            agent,
            no_hooks,
            no_mcp,
            yes,
            lang,
            url_to,
            block_to,
            exclude_local,
            compact,
            keep_agent_memory,
            proxy,
        }),
        Cmd::AgentMemory { cmd } => match cmd {
            AgentMemoryCmd::Import {
                agent,
                dry_run,
                include_similar,
                min_score,
                common,
            } => cmd::agent_memory::cli::import(
                &cmd::connect(&common)?,
                agent.as_deref(),
                cmd::agent_memory::import::Options {
                    dry_run,
                    include_similar,
                    min_score,
                },
            ),
            AgentMemoryCmd::Status { agent, json } => {
                cmd::agent_memory::cli::status(agent.as_deref(), json)
            }
        },
        Cmd::Recall {
            event,
            task,
            prompt,
            error,
            tool,
            budget,
            common,
        } => cmd::recall::run(
            &cmd::connect(&common)?,
            event,
            &cmd::recall::Req {
                task: task.as_deref(),
                prompt: prompt.as_deref(),
                error: error.as_deref(),
                tool: tool.as_deref(),
                budget,
            },
        ),
        Cmd::Guide { lang, full, common } => cmd::guide::run(&cmd::connect(&common)?, &lang, full),
        Cmd::Mcp { common } => cmd::mcp::run(cmd::connect(&common)?),
        Cmd::Update {
            check,
            background,
            force,
            common,
        } => cmd::update::run(cmd::update::UpdateArgs {
            check,
            json: common.json,
            background,
            force,
            flags: Flags {
                url: common.url,
                token: common.token,
            },
        }),
        Cmd::Export {
            note: Some(note),
            format,
            out,
            common,
            ..
        } => cmd::note_export::run(&mut cmd::connect(&common)?, &note, format.as_deref(), &out),
        Cmd::Export {
            note: None,
            space,
            paths,
            kinds,
            no_history,
            out,
            common,
            ..
        } => cmd::transfer::export(
            &mut cmd::connect(&common)?,
            &cmd::transfer::ExportArgs {
                space: space.as_deref(),
                paths: &paths,
                kinds: &kinds,
                no_history,
                out: &out,
            },
        ),
        Cmd::Import {
            src,
            space,
            own,
            on_conflict,
            axioms,
            dry_run,
            reject_secrets,
            common,
        } => cmd::transfer::import(
            &mut cmd::connect(&common)?,
            &cmd::transfer::ImportArgs {
                src: &src,
                space: space.as_deref(),
                own,
                on_conflict: on_conflict.as_deref(),
                axioms: axioms.as_deref(),
                dry_run,
                reject_secrets,
            },
        ),
        Cmd::Tree {
            target,
            depth,
            common,
        } => cmd::tree::run(&cmd::connect(&common)?, target.as_deref(), depth),
        Cmd::Read {
            targets,
            tier,
            section,
            rev,
            batch,
            max_tokens,
            budget,
            if_rev,
            since_rev,
            locator,
            focus,
            range,
            common,
        } => {
            let o = cmd::read::Opts {
                locator: locator.as_deref(),
                focus: focus.as_deref(),
                range: range.as_deref(),
                tier: tier.as_deref(),
                section: section.as_deref(),
                rev,
                batch,
                max_tokens,
                budget,
                if_rev,
                since_rev,
            };
            cmd::read::run(&cmd::connect(&common)?, &targets, &o)
        }
        Cmd::Write {
            target,
            file,
            message,
            base_rev,
            l0,
            refs,
            reject_secrets,
            common,
        } => {
            let o = cmd::write::Opts {
                file: file.as_deref(),
                message: message.as_deref(),
                base_rev,
                l0: l0.as_deref(),
                refs: &refs,
                reject_secrets,
            };
            cmd::write::run(&cmd::connect(&common)?, &target, &o)
        }
        Cmd::History {
            target,
            diff,
            revert,
            common,
        } => {
            let action = match (diff, revert) {
                (Some(d), _) => cmd::history::Action::Diff(d),
                (None, Some(r)) => cmd::history::Action::Revert(r),
                (None, None) => cmd::history::Action::List,
            };
            cmd::history::run(&cmd::connect(&common)?, &target, &action)
        }
        Cmd::Search {
            query,
            all,
            no_team,
            team_only,
            mode,
            top_k,
            rerank,
            budget,
            kind,
            insight_kind,
            certainty,
            status,
            decided_by,
            file,
            history,
            common,
        } => {
            let o = cmd::search::Opts {
                all,
                no_team,
                team_only,
                mode: &mode,
                top_k,
                rerank,
                budget,
                kinds: &kind,
                insight_kinds: &insight_kind,
                certainty: &certainty,
                status: &status,
                decided_by: decided_by.as_deref(),
                file: file.as_deref(),
                history,
            };
            cmd::search::run(&cmd::connect(&common)?, &query, &o)
        }
        Cmd::Attach {
            target,
            file,
            recognize,
            keep_original,
            append,
            no_wait,
            common,
        } => cmd::attach::run(
            &cmd::connect(&common)?,
            cmd::attach::AttachArgs {
                target: &target,
                file: &file,
                recognize,
                keep_original,
                append,
                no_wait,
            },
        ),
        Cmd::Docs {
            cmd:
                DocsCmd::Import {
                    files,
                    to,
                    titles,
                    no_original,
                    common,
                },
        } => cmd::docs::import(
            &cmd::connect(&common)?,
            &cmd::docs::ImportArgs {
                files: &files,
                to: &to,
                titles: &titles,
                no_original,
            },
        ),
        Cmd::Docs {
            cmd:
                DocsCmd::Retry {
                    ids,
                    space,
                    ocr,
                    common,
                },
        } => cmd::docs::retry(
            &cmd::connect(&common)?,
            &cmd::docs::RetryArgs {
                ids: &ids,
                space: space.as_deref(),
                ocr,
            },
        ),
        Cmd::Recognize { cmd } => {
            let (action, space, common) = match cmd {
                RecognizeCmd::List { space, common } => {
                    (cmd::attach::RecognizeAction::List, space, common)
                }
                RecognizeCmd::Status { id, space, common } => {
                    (cmd::attach::RecognizeAction::Status(id), space, common)
                }
                RecognizeCmd::Cancel { id, space, common } => {
                    (cmd::attach::RecognizeAction::Cancel(id), space, common)
                }
                RecognizeCmd::Retry { id, space, common } => {
                    (cmd::attach::RecognizeAction::Retry(id), space, common)
                }
            };
            cmd::attach::recognize(&cmd::connect(&common)?, space.as_deref(), action)
        }
        Cmd::Report {
            file,
            title,
            tags,
            area,
            refs,
            key,
            solution,
            common,
        } => {
            let a = cmd::report::ReportArgs {
                file: &file,
                title: title.as_deref(),
                tags: &tags,
                area: area.as_deref(),
                refs: &refs,
                key: key.as_deref(),
                solution: solution.as_deref(),
            };
            cmd::report::report(&cmd::connect(&common)?, &a)
        }
        Cmd::Log {
            cmd:
                LogCmd::Changelog {
                    kind,
                    title,
                    body_file,
                    refs,
                    area,
                    solution,
                    key,
                    common,
                },
        } => {
            let o = cmd::log::Changelog {
                kind: &kind,
                title: &title,
                body_file: body_file.as_deref(),
                refs: &refs,
                area: area.as_deref(),
                solution: solution.as_deref(),
                key: key.as_deref(),
            };
            cmd::log::changelog(&cmd::connect(&common)?, &o)
        }
        Cmd::Log {
            cmd:
                LogCmd::Term {
                    title,
                    definition,
                    aliases,
                    code,
                    not_to_confuse,
                    body_file,
                    area,
                    solution,
                    scope,
                    share_reason,
                    key,
                    common,
                },
        } => {
            let o = cmd::log::Term {
                title: &title,
                definition: &definition,
                aliases: &aliases,
                code: &code,
                not_to_confuse: &not_to_confuse,
                body_file: body_file.as_deref(),
                area: area.as_deref(),
                solution: solution.as_deref(),
                scope: scope.as_deref(),
                share_reason: share_reason.as_deref(),
                key: key.as_deref(),
            };
            cmd::log::term(&cmd::connect(&common)?, &o)
        }
        Cmd::Glossary {
            term,
            solution,
            common,
        } => cmd::glossary::run(
            &cmd::connect(&common)?,
            term.as_deref(),
            solution.as_deref(),
        ),
        Cmd::Log {
            cmd:
                LogCmd::Insight {
                    kind,
                    new,
                    scope,
                    share_reason,
                    force,
                    supersedes,
                    supersedes_rev,
                    solution,
                    common,
                },
        } => {
            let o = cmd::insight::Log {
                fields: new.fields(Some(&kind)),
                scope: scope.as_deref(),
                share_reason: share_reason.as_deref(),
                force,
                supersedes: supersedes.as_deref(),
                supersedes_rev,
                solution: solution.as_deref(),
            };
            cmd::insight::log(&cmd::connect(&common)?, &o)
        }
        Cmd::Insight { cmd } => insight(cmd),
        Cmd::Task { cmd } => task(cmd),
        Cmd::Question { cmd } => question(cmd),
        Cmd::Idea { cmd } => idea(cmd),
        Cmd::Chat { cmd, common } => cmd::chat::run(&cmd::connect(&common)?, cmd),
        Cmd::Work { cmd } => work(cmd),
        Cmd::Rules { cmd } => rules(cmd),
        Cmd::Team { cmd, common } => team(cmd, common),
        Cmd::Cache { cmd } => cache(cmd),
        Cmd::Sessions { cmd } => sessions(cmd),
        Cmd::Check { cmd } => check(cmd),
        Cmd::Vault { cmd } => vault(cmd),
        Cmd::Release {
            cmd:
                ReleaseCmd::Add {
                    version,
                    date,
                    tag,
                    notes_file,
                    from_git,
                    solution,
                    key,
                    common,
                },
        } => {
            let o = cmd::release::Add {
                version: &version,
                date: date.as_deref(),
                tag: tag.as_deref(),
                notes_file: notes_file.as_deref(),
                from_git: from_git.as_deref(),
                solution: solution.as_deref(),
                key: key.as_deref(),
            };
            cmd::release::add(&cmd::connect(&common)?, &o)
        }
        Cmd::Release {
            cmd:
                ReleaseCmd::Compare {
                    release,
                    with,
                    solution,
                    common,
                },
        } => cmd::release::compare(
            &cmd::connect(&common)?,
            &release,
            with.as_deref(),
            solution.as_deref(),
        ),
        Cmd::Release {
            cmd:
                ReleaseCmd::List {
                    solution,
                    page,
                    common,
                },
        } => cmd::release::list(&cmd::connect(&common)?, solution.as_deref(), page),
        Cmd::Changes {
            cmd:
                ChangesCmd::Flush {
                    since,
                    write,
                    all_entries,
                    no_docs,
                    all_docs,
                    solution,
                    common,
                },
        } => {
            let o = cmd::changes::Flush {
                since: since.as_deref(),
                write: write
                    .as_deref()
                    .map(|p| (!p.is_empty()).then_some(std::path::Path::new(p))),
                all_entries,
                no_docs,
                all_docs,
                solution: solution.as_deref(),
            };
            cmd::changes::flush(&cmd::connect(&common)?, &o)
        }
        Cmd::Link { args, common } => match args.as_slice() {
            [rm, id] if rm == "rm" => cmd::link::remove(&cmd::connect(&common)?, id),
            [src, kind, dst] => cmd::link::create(&cmd::connect(&common)?, src, kind, dst),
            _ => Err(CliError::input(
                "zam link SRC TYPE DST или zam link rm EDGE-ID",
            )),
        },
        Cmd::Links { target, common } => cmd::link::list(&cmd::connect(&common)?, &target),
        Cmd::Solution {
            cmd: SolutionCmd::Rename { name, opts },
        } => cmd::solution::rename(
            &cmd::connect(&opts.common)?,
            opts.solution.as_deref(),
            &name,
        ),
        Cmd::Solution {
            cmd: SolutionCmd::Access { cmd },
        } => {
            let (action, opts) = cmd.split();
            cmd::solution::run(
                &cmd::connect(&opts.common)?,
                opts.solution.as_deref(),
                &action,
            )
        }
    }
}

#[cfg(test)]
mod cli_tests;
