// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Числа разделов (M7.2, спецификация §5.3): описания для чтения с экрана и формат числа, правило
// устаревания после изменяющих запросов (`changesCounts`, `api.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  CountsCache,
  VISIBLE_REFRESH_MS,
  changesCounts,
  countDescription,
  countHint,
  countLabel,
  formatCount,
  notesLabel,
  openLabel,
  proposalsOpen,
  tasksSplit,
  type CountsSlot,
} from '../src/lib/counts.ts';

// M7.5 §8.8 п. 1: число раздела «Предложения» — кандидаты в Rules и уборки; сервер 0.0.17 — без
// `tidy`; решения по уборке (`accept`, `decline`) — изменяющие запросы, числа перечитываются
test('counts_include_tidy', () => {
  assert.equal(proposalsOpen({ rules: 2, tidy: 3 }), 5);
  assert.equal(proposalsOpen({ rules: 2, tidy: 3, team: 4 }), 9);
  assert.equal(proposalsOpen({ rules: 4 }), 4);
  assert.equal(proposalsOpen({ rules: 0, tidy: 0 }), 0);
  assert.equal(proposalsOpen(null), 0);
  assert.equal(changesCounts('POST', 'proposals/o:01KQ/accept'), true);
  assert.equal(changesCounts('POST', 'proposals/o:01KQ/decline'), true);
  assert.equal(changesCounts('GET', 'proposals?type=tidy'), false);
});

test('count_label_ru', () => {
  const ideas = [1, 2, 5, 11, 21, 122].map((n) => countLabel('ideas', n));
  assert.deepEqual(ideas, ['1 запись', '2 записи', '5 записей', '11 записей', '21 запись', '122 записи']);
  // разделитель разрядов ru-RU — неразрывный пробел
  assert.equal(formatCount(1234), '1 234');
  assert.equal(countLabel('tasks', 1234), '1 234 записи');
  assert.equal(countLabel('vault', 0), '0 записей');
  // «Код» — файлы карты кода, пространство — заметки
  assert.deepEqual([1, 3, 5].map((n) => countLabel('code', n)), ['1 файл', '3 файла', '5 файлов']);
  assert.deepEqual([1, 4, 11].map(notesLabel), ['1 заметка', '4 заметки', '11 заметок']);
  // «Вопросы» с открытыми — «без ответа N» в описании (слова чипа «Без ответа», M8.7); без открытых —
  // только число
  assert.equal(openLabel(2), 'без ответа 2');
  assert.equal(countDescription('questions', 3, 1), '3 записи, без ответа 1');
  assert.equal(countDescription('questions', 3, 0), '3 записи');
  assert.equal(countDescription('ideas', 122), '122 записи');
});

test('count_tasks_split_steps', () => {
  // «Задачи» с шагами планов (M7.3, §6.14 п. 10): число журнала — все записи, подсказка и описание
  // делят его на задачи доски и шаги (`task_steps` ответа сервера)
  assert.equal(tasksSplit(109, 72), '109 записей: 37 задач и 72 шага планов');
  assert.equal(tasksSplit(3, 1), '3 записи: 2 задачи и 1 шаг плана');
  assert.equal(tasksSplit(5, 0), null);
  assert.equal(countDescription('tasks', 109, 0, 72), '109 записей: 37 задач и 72 шага планов');
  assert.equal(countHint('tasks', 109, 72), '109 записей: 37 задач и 72 шага планов');
  // без шагов (и у старого сервера без `task_steps`) — прежние подсказка и описание
  assert.equal(countDescription('tasks', 5), '5 записей');
  assert.equal(countHint('tasks', 5), 'всего записей, без корзины');
  assert.equal(countHint('tasks'), 'всего записей, без корзины');
  // шаги бывают только у «Задач»
  assert.equal(countDescription('ideas', 4, 0, 2), '4 записи');
  assert.equal(countHint('code', 3, 2), 'файлов в карте кода');
  // разряды — как у числа журнала (неразрывный пробел)
  assert.equal(tasksSplit(1234, 1000), '1 234 записи: 234 задачи и 1 000 шагов планов');
});

test('changes_counts_rule', () => {
  const yes: [string, string][] = [
    ['POST', 'spaces/knowledge/entries'],
    ['POST', 'spaces/0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e12/vault'],
    ['PATCH', 'entries/01ABC'],
    ['DELETE', 'entries/01ABC'],
    ['POST', 'entries/01ABC/restore'],
    ['POST', 'entries/01ABC/supersede'],
    ['POST', 'entries/01ABC/retract'],
    ['POST', 'entries/01ABC/answer'],
    ['POST', 'entries/01ABC/decide'],
    ['POST', 'entries/01ABC/adopt'],
    ['POST', 'entries/01ABC/review'],
    ['POST', 'nodes'],
    ['DELETE', 'nodes/01ABC'],
    ['POST', 'nodes/01ABC/restore'],
    ['DELETE', 'vault/01ABC'],
    ['POST', 'vault/01ABC/move'],
    ['POST', 'cache/01ABC/promote'],
    // очистка карты кода — журнал «Код» пустеет (ревью r1, M1)
    ['DELETE', 'code?solution=0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e12'],
    // решение по кандидату в Rules (M7.3 §6.7 пп. 4–5): «кандидаты: N» и заметки Rules
    ['POST', 'proposals/o:01ABC/accept'],
    ['POST', 'proposals/01ABC/decline'],
    // импорт документов в заметки (M8.6): commit создаёт заметки
    ['POST', 'spaces/knowledge/docs/import/commit'],
    // перенос правила (M9.1, правила проекта §9): заметка в другом пространстве, источник — в корзине
    ['POST', 'nodes/01ABC/rule-move'],
  ];
  for (const [m, p] of yes) assert.equal(changesCounts(m, p), true, `${m} ${p}`);
  const no: [string, string][] = [
    ['GET', 'spaces/knowledge/entries?kind=idea'],
    ['GET', 'spaces/knowledge/counts'],
    ['GET', 'code/status?solution=0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e12'],
    ['PUT', 'nodes/01ABC'],
    ['PATCH', 'nodes/01ABC'],
    ['POST', 'nodes/01ABC/move'],
    ['DELETE', 'nodes/01ABC/attachments/ab/x.png'],
    ['POST', 'entries/01ABC/feedback'],
    ['POST', 'entries/01ABC/release'],
    ['PATCH', 'vault/01ABC'],
    ['POST', 'blobs'],
    ['POST', 'search'],
    ['POST', 'render'],
    ['GET', 'proposals/counts'],
    ['POST', 'proposals/o:01ABC/withdraw'],
    // анализ документов ничего не пишет (M8.6)
    ['POST', 'spaces/knowledge/docs/import/preview'],
  ];
  for (const [m, p] of no) assert.equal(changesCounts(m, p), false, `${m} ${p}`);
});

// ---- кэш `CountsCache` (ревью r1, M4): подставные хранилище, запрос, часы и отложенный вызов ----

/** Стенд кэша: `Map` слотов, запросы ждут `answer`, часы `clock.t`, отложенные вызовы — `flush`. */
function bench() {
  const store = new Map<string, CountsSlot<number>>();
  const calls: { key: string; resolve: (v: number) => void; reject: (e: Error) => void }[] = [];
  const deferred: (() => void)[] = [];
  const clock = { t: 1_000_000 };
  const cache = new CountsCache<number>({
    store,
    fetch: (user, space) =>
      new Promise<number>((resolve, reject) => calls.push({ key: `${user}|${space}`, resolve, reject })),
    now: () => clock.t,
    defer: (f) => deferred.push(f),
  });
  /** Выполнить отложенные загрузки. */
  const flush = () => deferred.splice(0).forEach((f) => f());
  /** Ответить на первый ждущий запрос ключа и дождаться записи слота. */
  const answer = async (key: string, v: number | Error) => {
    const i = calls.findIndex((c) => c.key === key);
    assert.ok(i >= 0, `нет запроса ${key}`);
    const [c] = calls.splice(i, 1);
    if (v instanceof Error) c.reject(v);
    else c.resolve(v);
    await new Promise((r) => setImmediate(r));
  };
  return { store, calls, cache, clock, flush, answer };
}

test('counts_cache_load_once_and_generation', async () => {
  const b = bench();
  // чтение без чисел — одна отложенная загрузка; повторное чтение, пока запрос в пути, — без второй
  assert.equal(b.cache.get('u1', 'knowledge'), null);
  b.flush();
  assert.equal(b.calls.length, 1);
  assert.equal(b.cache.get('u1', 'knowledge'), null);
  b.flush();
  assert.equal(b.calls.length, 1);
  await b.answer('u1|knowledge', 5);
  assert.equal(b.cache.get('u1', 'knowledge'), 5);
  b.flush();
  assert.equal(b.calls.length, 0, 'свежее число — без запроса');
  // `invalidate` во время запроса: пришедший ответ — устаревший, следующее чтение перечитывает
  b.cache.invalidate('u1', 'knowledge');
  assert.equal(b.cache.get('u1', 'knowledge'), 5, 'устаревшее число — на экране до нового');
  b.flush();
  b.cache.invalidate('u1');
  await b.answer('u1|knowledge', 6);
  assert.deepEqual(b.store.get('u1|knowledge')?.stale, true);
  assert.equal(b.cache.get('u1', 'knowledge'), 6);
  b.flush();
  await b.answer('u1|knowledge', 7);
  assert.deepEqual({ ...b.store.get('u1|knowledge'), at: 0 }, { value: 7, stale: false, at: 0 });
  // `load = false` — только загруженное, без запроса
  assert.equal(b.cache.get('u1', 'solution-x', false), null);
  b.flush();
  assert.equal(b.calls.length, 0);
});

test('counts_cache_error_without_retry', async () => {
  const b = bench();
  b.cache.get('u1', 'knowledge');
  b.flush();
  await b.answer('u1|knowledge', new Error('сбой'));
  // сбой — без чисел и без повторов на каждом чтении
  assert.equal(b.cache.get('u1', 'knowledge'), null);
  b.flush();
  assert.equal(b.calls.length, 0);
  // повтор — после устаревания; сбой при прежних числах оставляет их
  b.cache.invalidate('u1');
  b.cache.get('u1', 'knowledge');
  b.flush();
  await b.answer('u1|knowledge', 3);
  b.cache.invalidate('u1');
  b.cache.get('u1', 'knowledge');
  b.flush();
  await b.answer('u1|knowledge', new Error('сбой'));
  assert.equal(b.cache.get('u1', 'knowledge'), 3);
});

test('counts_cache_visible_not_more_often_than_30s', async () => {
  const b = bench();
  b.cache.get('u1', 'knowledge');
  b.flush();
  await b.answer('u1|knowledge', 1);
  // возврат на вкладку через 10 с — числа свежие, запроса нет
  b.clock.t += 10_000;
  b.cache.visible();
  b.cache.get('u1', 'knowledge');
  b.flush();
  assert.equal(b.calls.length, 0);
  // через 30 с после загрузки — перечитать
  b.clock.t += VISIBLE_REFRESH_MS - 10_000;
  b.cache.visible();
  b.cache.get('u1', 'knowledge');
  b.flush();
  assert.equal(b.calls.length, 1);
  await b.answer('u1|knowledge', 2);
  // сразу после перечитывания — снова не чаще раза в 30 с
  b.clock.t += 1_000;
  b.cache.visible();
  b.cache.get('u1', 'knowledge');
  b.flush();
  assert.equal(b.calls.length, 0);
  assert.equal(b.cache.get('u1', 'knowledge'), 2);
});

test('counts_cache_invalidate_scope', async () => {
  const b = bench();
  const G = '0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e12';
  const keys = [`owner|${G}`, `member|${G}`, 'owner|knowledge', 'member|knowledge', `member|01OTHERSOLUTIONID000000000`];
  for (const k of keys) b.store.set(k, { value: 1, stale: false, at: b.clock.t });
  const stale = () => keys.filter((k) => b.store.get(k)?.stale);
  // запись под владельцем: все его пространства и решения у всех (у администратора одно решение
  // видно под владельцем и участником, ревью r1 M6); личные пространства участника — нет
  b.cache.invalidate('owner');
  assert.deepEqual(stale(), [`owner|${G}`, `member|${G}`, 'owner|knowledge', `member|01OTHERSOLUTIONID000000000`]);
  for (const k of keys) b.store.set(k, { value: 1, stale: false, at: b.clock.t });
  // раскрытие решения под участником — это решение у всех пользователей
  b.cache.invalidate('member', G);
  assert.deepEqual(stale(), [`owner|${G}`, `member|${G}`]);
  for (const k of keys) b.store.set(k, { value: 1, stale: false, at: b.clock.t });
  // личное пространство — только своё
  b.cache.invalidate('member', 'knowledge');
  assert.deepEqual(stale(), ['member|knowledge']);
  for (const k of keys) b.store.set(k, { value: 1, stale: false, at: b.clock.t });
  // запрос без пользователя — всё
  b.cache.invalidate();
  assert.deepEqual(stale(), keys);
});
