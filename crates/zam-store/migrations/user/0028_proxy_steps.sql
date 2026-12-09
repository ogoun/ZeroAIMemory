-- user DB, задача 7 M9.1 (спецификация посредника памяти, этап 1, §8.3): шаги сессий от
-- локального посредника `zam proxy`, расход токенов моделей по дням и последняя квота агентов.
-- Зачем: шаг — один запрос агента к модели в сессии проекта (§8.1); из шагов строится точный
-- расход и (этап 2) пакет памяти; суточные числа и квота нужны странице расхода без перебора шагов.
--
-- Без пересборки (`rebuild: false`): новые таблицы и столбец `sessions.last_step_at` с частичным
-- индексом (`ALTER TABLE ADD COLUMN`, как 0017); прежние индексы и триггеры не меняются. Время —
-- TEXT, формат zam_store::time (UTC, шесть знаков долей): `started_at` клиента сервер приводит к
-- нему при записи. Перечни (`class`, `mode`) — без CHECK:
-- класс запроса, незнакомый этой версии, хранится исходной строкой
-- (`zam_core::proxy::RequestClass`).

-- ---------- шаги сессии (§8.1, §8.3) ----------
-- Ключ `(session_id, seq)`. Свободный номер — новый шаг; занятый — повтор, если в сессии уже есть
-- тот же шаг, иначе шаг получает `max(seq) + 1` (номера после сбоя состояния посредника, два
-- процесса при перезапуске) — правило `zam_store::insert_steps`. Внешний ключ на `sessions` без
-- каскада: шаги удаляет `gc_sessions` вместе с сессией (`SESSION_CHILDREN`). `calls` — JSON-массив
-- `zam_core::proxy::Call` (`args` — текст для чтения, не JSON), `quota` — JSON-объект пар
-- «имя — значение», поля расхода — `zam_core::proxy::Usage`. Содержимое (`prompt`, `calls`,
-- `answer`) — только у классов `main` и `subagent` (решает посредник); сервер маскирует секреты
-- и обрезает тексты по пределам `zam_core::proxy::limits`.
CREATE TABLE session_steps (
  session_id TEXT NOT NULL REFERENCES sessions(id),
  seq INTEGER NOT NULL,
  agent TEXT NOT NULL,
  class TEXT NOT NULL,
  mode TEXT NOT NULL,
  sub_id TEXT,
  turn_key TEXT,
  model TEXT,
  prompt TEXT,
  answer TEXT,
  started_at TEXT NOT NULL,
  ms INTEGER NOT NULL,
  status INTEGER NOT NULL,
  partial INTEGER NOT NULL DEFAULT 0,
  history_reset INTEGER NOT NULL DEFAULT 0,
  calls TEXT NOT NULL DEFAULT '[]',
  quota TEXT NOT NULL DEFAULT '{}',
  input_fresh INTEGER NOT NULL DEFAULT 0,
  cache_read INTEGER NOT NULL DEFAULT 0,
  cache_write_5m INTEGER NOT NULL DEFAULT 0,
  cache_write_1h INTEGER NOT NULL DEFAULT 0,
  output INTEGER NOT NULL DEFAULT 0,
  reasoning INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, seq));
-- окно расхода по сессиям (`GET /usage/models?group=session`) — диапазон `started_at`
CREATE INDEX session_steps_started ON session_steps(started_at);

-- ---------- расход моделей по дням (§8.3) ----------
-- Сумма запросов, ответов с кодом от 400 и расхода по дню UTC, агенту, модели, классу и решению
-- (`solution` — GUID; '' — «вне проекта»: строки `POST /usage/models`). Обновляется в той же
-- транзакции, что и вставка шагов (повтор шага не считается). Неизвестная модель — ''.
-- Сессии не принадлежит: `gc_sessions` её не трогает.
CREATE TABLE model_usage_daily (
  day TEXT NOT NULL,
  agent TEXT NOT NULL,
  model TEXT NOT NULL,
  class TEXT NOT NULL,
  solution TEXT NOT NULL DEFAULT '',
  requests INTEGER NOT NULL DEFAULT 0,
  errors INTEGER NOT NULL DEFAULT 0,
  input_fresh INTEGER NOT NULL DEFAULT 0,
  cache_read INTEGER NOT NULL DEFAULT 0,
  cache_write_5m INTEGER NOT NULL DEFAULT 0,
  cache_write_1h INTEGER NOT NULL DEFAULT 0,
  output INTEGER NOT NULL DEFAULT 0,
  reasoning INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, agent, model, class, solution)) WITHOUT ROWID;

-- ---------- ключи пачек расхода (§8.2, §8.3) ----------
-- Ключ `batch_id` пачки `POST /usage/models`, уже прибавленной к суммам дня: повтор пачки с тем
-- же ключом (ответ сервера не дошёл, посредник досылает спул) сумм не меняет. `at` — момент
-- приёма; ключи старше 7 дней удаляются при приёме следующей пачки (индекс по `at`).
CREATE TABLE usage_batches (
  id TEXT PRIMARY KEY,
  at TEXT NOT NULL);
CREATE INDEX usage_batches_at ON usage_batches(at);

-- ---------- последняя квота агентов (§7.4, §8.3) ----------
-- Последнее наблюдение квоты по каждому агенту: `at` — начало шага, `quota` — JSON-объект пар
-- «имя заголовка — значение» (без секретов). Наблюдение старше хранимого его не заменяет.
CREATE TABLE agent_quota (
  agent TEXT PRIMARY KEY,
  at TEXT NOT NULL,
  quota TEXT NOT NULL);

-- ---------- последний шаг сессии (§8.4; рецензия T13, раунд исправлений 1) ----------
-- Начало самого позднего шага классов `main` и `subagent` (шаги с содержимым): его ставит
-- `zam_store::insert_steps` в той же транзакции — `max(last_step_at, started_at)` записанных
-- шагов (досланный спулом старый шаг момент не уменьшает). Нужен разделу «Последнее известное
-- состояние»: кандидаты дайджеста (`zam_store::digest_candidates`) — незавершённые корневые
-- сессии решения со снимком хука или шагом не раньше окна, без пробы `session_steps` у каждой
-- сессии; шаг — и признак живости сессии. Частичный индекс — ровно отбор кандидатов.
ALTER TABLE sessions ADD COLUMN last_step_at TEXT;
CREATE INDEX sessions_open_root ON sessions(solution_guid)
  WHERE ended_at IS NULL AND parent_id IS NULL;
