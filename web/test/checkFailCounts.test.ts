// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Счётчик всех провалов «Проверки памяти» (M8.10 §8): строка над «Проваленные пробы» —
// «Провалов: N (показаны M)» и разбивка по советам и видам проб теми же словами, что у
// `zam check report`; неизвестные коды — как есть; поля нет или провалов нет — строки нет.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { FAIL_ADVICE_TEXT, PROBE_KIND_TEXT, failCountsText, type FailCounts } from '../src/lib/checkVerdict.ts';

const SPEC: FailCounts = {
  total: 27,
  by_kind: {
    probe: { term: 10, ranking: 6, neighbor: 4 },
    cache: { term: 2, ranking: 3 },
    negative: { prompt_threshold: 2 },
  },
};

test('пример спецификации: 27 провалов, в списке 20', () => {
  assert.deepEqual(failCountsText(SPEC, 20), {
    head: 'Провалов: 27 (показаны 20)',
    detail:
      'нет слов спрашивающего 12, ниже предела 9, соседняя запись 4, подсказки к постороннему 2; ' +
      'по видам: вопросы исполнителя 20, из кэша выжимок 5, посторонние 2',
  });
});

test('все провалы в списке — без «показаны»', () => {
  const fc: FailCounts = { total: 3, by_kind: { manual: { neighbor: 1 }, probe: { ranking: 2 } } };
  assert.deepEqual(failCountsText(fc, 3), {
    head: 'Провалов: 3',
    detail: 'ниже предела 2, соседняя запись 1; по видам: вопросы исполнителя 2, ручные 1',
  });
});

test('неизвестные коды и виды — как есть, по алфавиту после известных; нули пропускаются', () => {
  const fc: FailCounts = {
    total: 6,
    by_kind: {
      zeta: { term: 1 },
      probe: { zz_new: 2, term: 1, ranking: 0 },
      alpha: { aa_new: 2 },
    },
  };
  assert.deepEqual(failCountsText(fc, 6), {
    head: 'Провалов: 6',
    detail: 'нет слов спрашивающего 2, aa_new 2, zz_new 2; по видам: вопросы исполнителя 3, alpha 2, zeta 1',
  });
});

test('поля нет, провалов нет — строки нет', () => {
  assert.equal(failCountsText(undefined, 0), null);
  assert.equal(failCountsText(null, 5), null);
  assert.equal(failCountsText({ total: 0, by_kind: {} }, 0), null);
});

test('слова советов и видов — те же, что в отчёте CLI', () => {
  assert.deepEqual(Object.keys(FAIL_ADVICE_TEXT), ['term', 'ranking', 'neighbor', 'prompt_threshold']);
  assert.equal(FAIL_ADVICE_TEXT.prompt_threshold, 'подсказки к постороннему');
  assert.equal(PROBE_KIND_TEXT.manual, 'ручные');
});
