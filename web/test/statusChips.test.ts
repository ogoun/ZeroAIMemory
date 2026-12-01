// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Чипы статусов «Вопросов» и «Словаря» (M8.7, правило счётчиков WebUI — ТЗ §15.1): наборы, число
// чипа по ответу `entries/counts`, «Все» — сумма прочих и чип по умолчанию.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ALL_CHIP, QUESTION_CHIPS, TERM_CHIPS, chipEmpty, chipHas, chipStatuses, chipTotal, chipsOf } from '../src/lib/statusChips.ts';

test('question_chips_unanswered_first_all_last', () => {
  assert.deepEqual(
    QUESTION_CHIPS.map((c) => [c.id, c.title]),
    [
      ['open', 'Без ответа'],
      ['answered', 'Отвеченные'],
      ['obsolete', 'Неактуальные'],
      ['all', 'Все'],
    ],
  );
  assert.equal(ALL_CHIP, 'all');
  assert.deepEqual(chipStatuses(QUESTION_CHIPS, 'open'), ['open']);
  assert.deepEqual(chipStatuses(QUESTION_CHIPS, ALL_CHIP), []);
  assert.equal(chipEmpty(QUESTION_CHIPS, 'open'), 'Вопросов без ответа нет.');
  assert.equal(chipEmpty(QUESTION_CHIPS, 'нет такого'), 'Вопросов нет.');
});

test('chip_totals_sum_to_all', () => {
  const c = { open: 2, answered: 5, obsolete: 1 };
  assert.equal(chipTotal(QUESTION_CHIPS, 'open', c), 2);
  assert.equal(chipTotal(QUESTION_CHIPS, ALL_CHIP, c), 8);
  // сумма чипов статусов = «Все»
  const parts = QUESTION_CHIPS.filter((x) => x.id !== ALL_CHIP).reduce((n, x) => n + chipTotal(QUESTION_CHIPS, x.id, c), 0);
  assert.equal(parts, chipTotal(QUESTION_CHIPS, ALL_CHIP, c));
  // статусы чужого вида в «Все» не попадают
  assert.equal(chipTotal(TERM_CHIPS, ALL_CHIP, { active: 4, superseded: 1, retracted: 2, open: 9 }), 7);
  assert.deepEqual(
    chipsOf(TERM_CHIPS, { active: 4, superseded: 1, retracted: 2 }).map((x) => `${x.title} ${x.count}`),
    ['Действующие 4', 'Заменённые 1', 'Отозванные 2', 'Все 7'],
  );
  // чисел нет — чипы без чисел
  assert.ok(chipsOf(QUESTION_CHIPS, null).every((x) => x.count === undefined));
});

test('chip_has_status', () => {
  assert.equal(chipHas(QUESTION_CHIPS, ALL_CHIP, 'obsolete'), true);
  assert.equal(chipHas(QUESTION_CHIPS, 'open', 'obsolete'), false);
  assert.equal(chipHas(QUESTION_CHIPS, 'open', 'open'), true);
  assert.equal(chipHas(TERM_CHIPS, 'active', null), false);
});
