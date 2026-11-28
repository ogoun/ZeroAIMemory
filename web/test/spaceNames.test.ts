// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Пространство по-человечески (M7.7, решение 184): имя решения, «Knowledge», «Rules», «Human».
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { spaceLabel, spaceLabelMap, spaceLabelOf } from '../src/lib/spaceNames.ts';

test('spaceLabel: решение — имя, фиксированные — по виду', () => {
  assert.equal(spaceLabel({ kind: 'solution', name: 'Проект Альфа' }), 'Проект Альфа');
  assert.equal(spaceLabel({ kind: 'solution', name: '  ' }), 'решение без имени');
  assert.equal(spaceLabel({ kind: 'knowledge', name: 'что угодно' }), 'Knowledge');
  assert.equal(spaceLabel({ kind: 'rules', name: null }), 'Rules');
  assert.equal(spaceLabel({ kind: 'human' }), 'Human');
  // вид неизвестен (элемент работы: только имя) — имя как есть
  assert.equal(spaceLabel({ name: 'Knowledge' }), 'Knowledge');
  assert.equal(spaceLabel(null), '');
});

test('spaceLabelMap/spaceLabelOf: справочник id → имя, чужое — пусто', () => {
  const m = spaceLabelMap([
    { id: 's1', kind: 'solution', name: 'Проект' },
    { id: 'k', kind: 'knowledge', name: 'Knowledge' },
    { kind: 'rules', name: 'без id' },
  ]);
  assert.equal(m.size, 2);
  assert.equal(spaceLabelOf(m, 's1'), 'Проект');
  assert.equal(spaceLabelOf(m, 'k'), 'Knowledge');
  assert.equal(spaceLabelOf(m, 'нет'), '');
  assert.equal(spaceLabelOf(m, null), '');
});
