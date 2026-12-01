//! Шаблоны по умолчанию блока инструкции агента (§14.2) и полный протокол `GET /agent-guide`.
//!
//! Блок v8 (ниже, M6.5 §8); до него v7 и v6 (M4.5 §11, M5.5 — строка об отчётах `zam report`,
//! M5.6 — строка о карте кода и ссылках `путь#Тип::метод`, M5.7 — строка об идеях): правило —
//! одна строка, не больше 500 токенов bge-m3 в худшем случае теста (ru и en); пояснения — в
//! протоколе (`guide.{ru,en}.md`), а не в блоке. Ради строки v5 в протокол перенесены «исследование —
//! `insight_kinds=[experiment,failure]`», «не про проект — `scope=global`» и «пиши
//! каноническими терминами»; ради строки v6 — «(409 — перечитай)», «заметке — `l0`», «перед
//! работой» и «в чате», строки задач и вопросов слиты (порядок предложения идеи приходит с
//! разделом `### Идеи` дайджеста). Строки ru и en синхронны.
//!
//! Блок v7 (M6 §13, задача 13a): в строке поиска — когда звать фокус («длинное и дорогая модель —
//! `focus`»); в протокол перенесены «; `certainty` меняй с `reason`» (раздел «Решения и
//! противоречия») и «функция — `путь#Тип::метод`» (раздел «Карта кода»). Правило отвергнутых
//! подходов, «один `focus` на пачку», вид ссылки на код в отчёте, сессия MCP — только в
//! протоколе и описаниях MCP (принцип §13: в блоке — то, что нужно каждой сессии).
//!
//! Блок v8 (M6.5 §8, задача 7): строка идей — новые идеи человека агент разбирает сам
//! (action=review) после текущего шага; в режиме `propose` — предлагает, решает человек.
//! Правило M5.7 «без ответа «начать» не начинай» — в протоколе (раздел «Идеи», режим
//! `propose`); шаги разбора и пункты плана из идей — подраздел «Разбор идей» протокола. Строка
//! блока по плану (задача 7: «(`action=review`), когда закончишь текущий шаг») давала 505 токенов
//! ru и 501 en в худшем случае теста: `action=review` — без обратных кавычек, как в
//! строке-указании дайджеста, и «после текущего шага» — 500 ru и 497 en **[решение координатора,
//! ruling 11]**.
//!
//! Блок v9 (M8.3, облегчённый протокол; пилот исследования эффекта памяти 2026-11-30: протокол v8
//! удваивал расход токенов на коротких задачах, 37 % вызовов — операции памяти): без
//! обязательного поиска перед задачей — опора на подсказки хуков, поиск — когда в них нет нужного
//! о решениях, причинах, сбоях, незнакомом коде; запись — в конце задачи и только суть (ловушка,
//! сбой, выбор, заметное изменение), без `changelog` на каждое изменение; без `memory_cache_put` и
//! `focus` в блоке (остались в протоколе); `task` — для многошаговой задачи; `zam guide` — если
//! неясно; Строка кода сжата до перечня команд.
//! Худший случай теста — не больше v8 (ru −2, en 0 токенов к v8 на одной подстановке).
//!
//! Блок v10 (M8.5, буфер изменений): правило владельца «веди всю историю изменений, актуализируй
//! документацию» заставляло агента читать и править CHANGELOG.md и документы на каждой задаче
//! (замер M8.4: много ходов и контекста), а протокол `zam guide` в облегчённом режиме агент не
//! читает — поэтому строка записи в блоке: изменение — `changelog` в память, CHANGELOG.md и
//! документы — в ключевых точках (`zam changes flush`). Ради неё сжаты другие строки: поиск
//! («Опора — подсказки хуков; мало — …»), отчёт, «ответ → `answer`», «идеи человека», `axiom`
//! «по слову пользователя», «сжатие — `recovery`» (ru). Худший случай теста — не больше v8 (ru 0,
//! en 0 токенов к v8 на одной подстановке).
//!
//! Шаблон — текст между маркерами `<!-- zeroaimemory:begin vN -->` и `<!-- zeroaimemory:end -->`
//! (маркеры добавляет [`super::render_block`]). Подстановки:
//! - `{url}` — внешний адрес сервера (`server.public_url` или адрес запроса);
//! - `{solution}` — решение: «имя» и GUID, если оно выбрано, иначе указание на `zam init`;
//! - `{rules}` — можно ли агенту писать в Rules.
//!
//! Токен в блок не подставляется **[решение контроллера, задача 11 M4]**: блок попадает в
//! репозиторий, а `zam` и MCP берут токен из `ZAM_TOKEN` или `~/.zeroaimemory/config.toml`.

/// Шаблон по умолчанию (одинаков для Claude Code, AGENTS.md и Codex), русский.
pub const BLOCK_RU: &str = "\
## Память ZeroAIMemory
ZeroAIMemoryUrl={url}
Решение: {solution}.
Без MCP — `zam`; неясно — протокол `zam guide`.

- Опора — подсказки хуков; мало — `memory_search` → `memory_read`: решения, причины, сбои, незнакомый код.
- В конце задачи — суть: ловушка, сбой → `insight` gotcha|failure с триггерами; выбор → decision; изменение → `changelog`; CHANGELOG.md и документы — в ключевых точках (`zam changes flush`).
- `memory_log <kind>` пишет, `memory_update_entry` с `rev` правит; устарело → supersede/retract.
- Итог исследования → `insight`, пользователю — `zam report`.
- Многошаговая задача → `task` (`status` с `next_step`); вопрос человеку → `question`, ответ → `answer`.
- Идея → `idea`; идеи человека разбирай сам (action=review) после текущего шага; режим `propose` — предлагай, решает человек.
- Код — `refs.files`, `zam code map`, `zam code sym`; новое понятие → `term`.
- `axiom` — только по слову пользователя; несогласен — `hypothesis`/`theorem` с `contradicts` и скажи ему.
- Секреты, хосты → `memory_vault`. {rules}
- Без хуков `memory_recall`: новый тип файла, ошибка; сжатие — `recovery`; субагенту — `brief`.
";

/// Шаблон по умолчанию, английский.
pub const BLOCK_EN: &str = "\
## ZeroAIMemory memory
ZeroAIMemoryUrl={url}
Solution: {solution}.
No MCP — `zam`; unclear — protocol `zam guide`.

- Hook hints first; if they lack decisions, reasons, failures, unfamiliar code — `memory_search` → `memory_read`.
- At task end, the essence: gotcha, failure → `insight` gotcha|failure with triggers; choice → decision; change → `changelog`; CHANGELOG.md and docs — at key points (`zam changes flush`).
- `memory_log <kind>` writes, `memory_update_entry` with `rev` edits; outdated → supersede/retract.
- Research outcome — `zam report` for the user, `insight` for yourself.
- Multi-step task → `task` (`status` with `next_step`); question for the human → `question`, answer → `answer`.
- Idea → `idea`; review human ideas yourself (action=review) after the current step; in `propose` mode — propose, the human decides.
- Code — `refs.files`, `zam code map`, `zam code sym`; new concept → `term`.
- `axiom` — only on the user's word; if you disagree — `hypothesis`/`theorem` with `contradicts` and tell the user.
- Secrets, hosts → `memory_vault`. {rules}
- Without hooks `memory_recall`: new file type, error; after compaction — `recovery`; for a subagent — `brief`.
";

/// `{solution}` без выбранного решения.
pub const SOLUTION_AUTO_RU: &str = "`.zeroaimemory/solution.toml` (создаёт `zam init`)";
pub const SOLUTION_AUTO_EN: &str = "`.zeroaimemory/solution.toml` (created by `zam init`)";

/// `{rules}`: запись агента в Rules разрешена / запрещена (запрещена — пусто: запись и так
/// получит 403 с объяснением, а блок экономит токены).
pub const RULES_WRITE_RU: &str = "Общие правила — в Rules.";
pub const RULES_READONLY_RU: &str = "";
pub const RULES_WRITE_EN: &str = "Shared rules go to Rules.";
pub const RULES_READONLY_EN: &str = "";

/// Полный протокол работы с памятью (`GET /api/v1/agent-guide`, `zam guide`): §9.3 и §14.
pub const GUIDE_RU: &str = include_str!("guide.ru.md");
pub const GUIDE_EN: &str = include_str!("guide.en.md");
