// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Рабочее место разбора записей (M7.7, спецификация §13.3, решения 185–189): вид записи в падежах,
// типы связи словами, «почему связана», подсказки без повторов, доказательства гипотезы, факты
// ссылок на файлы.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  LINK_TYPES,
  between,
  daysSince,
  edgeRef,
  kindNoun,
  linkTypeText,
  mergeSuggestions,
  proofsOf,
  staleFact,
  whyText,
  type LinkSuggestion,
} from '../src/lib/recordTools.ts';

test('record_kind_cases', () => {
  assert.equal(kindNoun({ kind: 'insight', insight_kind: 'gotcha' }, 'acc'), 'ловушку');
  assert.equal(kindNoun({ kind: 'insight', insight_kind: 'failure' }, 'gen'), 'сбоя');
  assert.equal(kindNoun({ kind: 'insight', insight_kind: 'decision' }), 'решение');
  assert.equal(kindNoun({ kind: 'term' }, 'acc'), 'термин');
  assert.equal(kindNoun({ kind: 'insight', insight_kind: 'nope' }, 'acc'), 'запись');
  assert.equal(kindNoun(null), 'запись');
});

test('record_link_types_and_why', () => {
  assert.deepEqual(
    LINK_TYPES.map((t) => t.label),
    ['связана с', 'уточняет', 'опровергает', 'зависит от', 'исправляет', 'часть'],
  );
  assert.equal(linkTypeText('relates_to'), 'связана с');
  assert.equal(linkTypeText('derived_from'), 'уточняет');
  assert.equal(linkTypeText('links_to'), 'ссылается на');
  assert.equal(linkTypeText('x_y'), 'x_y');
  assert.equal(whyText(['link:relates_to', 'files:src/a.rs']), 'связь «связана с»; те же файлы: src/a.rs');
  assert.equal(whyText(['named', 'named', 'pair']), 'её видел исполнитель; вторая запись кандидата');
  assert.equal(edgeRef('i:01ABC'), 'e:01ABC');
  assert.equal(edgeRef('t:01ABC'), 'e:01ABC');
});

test('record_suggestions_merge_and_proofs', () => {
  const s = (ref: string, why: string[], extra: Partial<LinkSuggestion> = {}): LinkSuggestion => ({ ref, title: ref, space: 'ZeroAgent', why, ...extra });
  const got = mergeSuggestions('i:SELF', [
    [s('i:A', ['files:a.rs'], { certainty: 'theorem', created_at: '2026-11-16T10:00:00Z' })],
    [s('i:A', ['named']), s('i:SELF', ['pair']), s('i:B', ['named'], { certainty: 'hypothesis' })],
  ]);
  assert.deepEqual(
    got.map((x) => [x.ref, x.why]),
    [
      ['i:A', ['files:a.rs', 'named']],
      ['i:B', ['named']],
    ],
  );
  // доказательство — theorem/axiom позже гипотезы
  assert.deepEqual(
    proofsOf(got, '2026-11-16T06:00:00Z').map((p) => p.ref),
    ['i:A'],
  );
  assert.deepEqual(proofsOf(got, '2026-11-17T06:00:00Z'), []);
});

test('record_stale_facts', () => {
  const at = '2026-11-16T06:05:00Z';
  assert.equal(between(at, '2026-11-16T06:39:00Z'), '34 мин');
  assert.equal(between(at, '2026-11-16T20:05:00Z'), '14 ч');
  assert.equal(between(at, '2026-11-21T06:05:00Z'), '5 сут');
  assert.equal(
    staleFact({ path: 'a.rs', state: 'stale', stale_reason: 'source_changed', stale_at: '2026-11-16T07:35:00Z' }, at),
    'файл изменился через 1 ч после записи',
  );
  assert.equal(staleFact({ path: 'a.rs', state: 'stale', stale_reason: 'symbol_removed' }, at), 'символа больше нет');
  assert.equal(staleFact({ path: 'a.rs', state: 'ok' }, at), 'без изменений');
  assert.equal(daysSince('2026-11-16T00:00:00Z', Date.parse('2026-11-28T12:00:00Z')), 12);
  assert.equal(daysSince(null), null);
});

test('mergeSuggestions keeps first-seen order and independent reasons for 5000 records', () => {
  const rows = Array.from({ length: 5000 }, (_, i) => ({
    ref: 'k:' + i, title: 'Card ' + i, space: 'Project', why: ['named'],
  }));
  const again = rows.toReversed().map((row) => ({ ...row, title: 'Other', why: ['pair', 'named'] }));
  const result = mergeSuggestions('k:3', [rows, again]);
  assert.equal(result.length, 4999);
  assert.equal(result[3].title, 'Card 4');
  assert.equal(result.at(-1)?.ref, 'k:4999');
  assert.deepEqual(result[0].why, ['named', 'pair']);
  assert.deepEqual(rows[0].why, ['named']);
});
