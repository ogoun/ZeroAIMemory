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
//! Блок v11 (M8.7 §5.1, дисциплина памяти в долгой сессии): строки «событие → действие» вместо
//! «В конце задачи — суть» — веха (этап сделан, прогон начат или завершён, ждёшь человека) → сразу
//! `status` и `next_step`; замер → `insight` experiment; ловушка → триггер `command_regex` (до
//! команды) и `error_regex` (после); одна память — не встроенная память агента; без строк
//! `ZeroAIMemory:` от хуков — сам `memory_recall`. Ради предела 500 токенов (ориентир спецификации
//! давал 604 ru и 598 en) в протокол `zam guide` (раздел «Вехи и задача» и прежние разделы)
//! перенесены **[решение исполнителя M8.7]**: перечень «решения, причины, сбои, незнакомый код»
//! у поиска, «Итог исследования → `insight`, пользователю — `zam report`» (отчёт — ещё и в
//! инструкции MCP), режим `propose` в строке идей (его строка дайджеста сама говорит
//! `action=propose`), `hypothesis`/`theorem` в строке `axiom` (осталось `contradicts`), `file_glob`
//! в строке ловушки, «новый тип файла» и подписи событий `memory_recall`; строки вопроса и идеи,
//! секретов и одной памяти слиты. Худший случай теста — 497 ru и 495 en.
//!
//! Блок v12 (0.0.40, стоимость протокола): запись только новой повторно полезной ловушки;
//! триггер выбирается по пользе, разовый сбой записи не требует. Остальные строки сохранены.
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

- Опора — подсказки хуков; мало — `memory_search` → `memory_read`.
- Многошаговая работа → `task`; веха (этап сделан, прогон начат или завершён, ждёшь человека) → сразу `status` и `next_step`.
- Замер → `insight` experiment; новая повторно полезная ловушка → gotcha|failure с подходящим триггером; разовый сбой — без записи.
- Выбор → decision; изменение → `changelog`; CHANGELOG.md и документы — в ключевых точках (`zam changes flush`).
- `memory_log <kind>` пишет, `memory_update_entry` с `rev` правит; устарело → supersede/retract.
- Вопрос человеку → `question`, ответ → `answer`; идея → `idea`, идеи человека разбирай сам (action=review) после текущего шага.
- Код — `refs.files`, `zam code map|sym`; новое понятие → `term`.
- `axiom` — только по слову пользователя; несогласен — `contradicts` и скажи ему.
- Секреты, хосты → `memory_vault`; задачи, итоги, ловушки — только здесь, не во встроенной памяти агента. {rules}
- Нет строк `ZeroAIMemory:` — сам `memory_recall` (session_start, recovery, post_tool, brief).
";

/// Шаблон по умолчанию, английский.
pub const BLOCK_EN: &str = "\
## ZeroAIMemory memory
ZeroAIMemoryUrl={url}
Solution: {solution}.
No MCP — `zam`; unclear — protocol `zam guide`.

- Hook hints first; if not enough — `memory_search` → `memory_read`.
- Multi-step work → `task`; milestone (stage done, run started or finished, waiting for the human) → `status` and `next_step` at once.
- Measurement → `insight` experiment; new, reusable gotcha/failure → gotcha|failure with a suitable trigger; one-off failure — no entry.
- Choice → decision; change → `changelog`; CHANGELOG.md and docs — at key points (`zam changes flush`).
- `memory_log <kind>` writes, `memory_update_entry` with `rev` edits; outdated → supersede/retract.
- Question for the human → `question`, answer → `answer`; idea → `idea`, review human ideas yourself (action=review) after the current step.
- Code — `refs.files`, `zam code map|sym`; new concept → `term`.
- `axiom` — only on the user's word; if you disagree — `contradicts` and tell the user.
- Secrets, hosts → `memory_vault`; tasks, outcomes, gotchas — only here, not in the agent's built-in memory. {rules}
- No `ZeroAIMemory:` lines — call `memory_recall` (session_start, recovery, post_tool, brief).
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

/// Краткий протокол `zam guide`; полный текст — `zam guide --full` или REST без `brief=true`.
pub const GUIDE_BRIEF_RU: &str = "\
# ZeroAIMemory — краткий протокол

- Адрес и решение — в `.zeroaimemory/solution.toml`; без MCP используй `zam`.
- Опирайся на подсказки хуков. Если нужного нет — `memory_search`, затем `memory_read` пачкой.
- Многошаговой работе нужна `task`; на вехе обнови `status` и `next_step`.
- Выбор записывай как decision, изменение — changelog, замер — insight experiment.
- Записывай только новую повторно полезную ловушку gotcha/failure и подходящие триггеры; разовый сбой записи не требует.
- `memory_log <kind>` пишет; `memory_update_entry` с актуальным `rev` правит; устаревшее — supersede/retract.
- Вопрос человеку — question, его ответ — answer; идея — idea, идеи человека разбирай после текущего шага.
- Код указывай в `refs.files`; карта — `zam code map`, символ — `zam code sym`; новое понятие — term.
- `axiom` — только по прямому слову пользователя; при несогласии — `contradicts` и скажи ему.
- Секреты и хосты — memory_vault. Задачи, итоги и ловушки — в ZeroAIMemory, не во встроенной памяти агента.
- Нет подсказок `ZeroAIMemory:` — вызови `memory_recall` (session_start, recovery, post_tool или brief).
- Не имитируй хуки командой `zam hook`: они вызываются агентом автоматически.

Полный протокол: `zam guide --full`.
";

pub const GUIDE_BRIEF_EN: &str = "\
# ZeroAIMemory — brief protocol

- The server and solution are in `.zeroaimemory/solution.toml`; without MCP, use `zam`.
- Start with hook hints. If they are insufficient, use `memory_search`, then batch `memory_read`.
- Create a `task` for multi-step work; update `status` and `next_step` at every milestone.
- Record choices as decision, changes as changelog, and measurements as insight experiment.
- Record only a new, reusable gotcha/failure with suitable triggers; a one-off failure needs no entry.
- `memory_log <kind>` writes; `memory_update_entry` with the current `rev` edits; supersede/retract outdated entries.
- Use question for the human and answer for their reply; idea for ideas, and review human ideas after the current step.
- Link code through `refs.files`; use `zam code map` and `zam code sym`; record new concepts as term.
- `axiom` requires the user's explicit word; if you disagree, use `contradicts` and tell them.
- Keep secrets and hosts in memory_vault. Keep tasks, outcomes, and gotchas in ZeroAIMemory, not built-in agent memory.
- Without `ZeroAIMemory:` hints, call `memory_recall` (session_start, recovery, post_tool, or brief).
- Do not imitate hooks with `zam hook`: the agent invokes them automatically.

Full protocol: `zam guide --full`.
";
