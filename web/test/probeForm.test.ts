// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Окна набора проб «Проверки памяти» (M7.4, спецификация §7.7 п. 1): цели-ссылки формы
// `<буква>:<id>`, вопрос и причина снятия — в пределах сервера.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { probesShown, questionError, reasonError } from '../src/lib/probeForm.ts';
import { parseProbeTargets } from '../src/lib/probeTargets.ts';

const id = (n: number) => `01KQ0000000000000000000E${String(n).padStart(2, '0')}`;

test('probe_targets_ref_form', () => {
  // пробел, запятая, перевод строки; повтор — один раз
  assert.deepEqual(parseProbeTargets(` i:${id(1)}, n:${id(2)}\nt:${id(3)} i:${id(1)} `), { refs: [`i:${id(1)}`, `n:${id(2)}`, `t:${id(3)}`] });
  // не та форма: без буквы, заглавная буква, короткий id
  const bad = parseProbeTargets(`${id(1)} I:${id(2)} i:123`);
  assert.ok('error' in bad);
  assert.match(bad.error, new RegExp(`^«${id(1)}», «I:${id(2)}», «i:123» — не ссылки вида <буква>:<id>`));
  assert.deepEqual(parseProbeTargets('  '), { error: 'Нужна хотя бы одна цель — запись, которую вопрос должен находить.' });
  const six = [1, 2, 3, 4, 5, 6].map((n) => `i:${id(n)}`).join(' ');
  assert.deepEqual(parseProbeTargets(six), { error: 'Целей — не больше 5: оставьте главные записи.' });
});

test('probe_question_and_reason_limits', () => {
  assert.equal(questionError('  '), 'Введите вопрос — так, как его задал бы агент.');
  assert.equal(questionError('Как устроен сборщик мусора блобов?'), '');
  assert.equal(questionError('я'.repeat(513)), 'Вопрос — не длиннее 512 символов (сейчас 513).');
  assert.equal(reasonError(' аб '), 'Причина — от 3 символов: что в пробе неверно.');
  assert.equal(reasonError('цель замещена'), '');
  assert.equal(reasonError('я'.repeat(501)), 'Причина — не длиннее 500 символов (сейчас 501).');
});

test('probes_shown_vs_active_count', () => {
  // правило счётчиков (M8.7): список проб — последние 200 по фильтру; короче числа — «из N»
  const sum = { active: 340, by_kind: { probe: 300, cache: 40 }, by_split: { dev: 250, test: 90 } };
  const f = (kind = '', status = 'active', split = '') => ({ kind, status, split });
  assert.equal(probesShown(200, f(), sum, 200), 'Показаны 200 последних проб из 340 — уточните фильтры.');
  assert.equal(probesShown(40, f('cache'), sum, 200), '');
  assert.equal(probesShown(200, f('probe'), sum, 200), 'Показаны 200 последних проб из 300 — уточните фильтры.');
  assert.equal(probesShown(90, f('', 'active', 'test'), sum, 200), '');
  // сочетание без числа в сводке — только при полной странице
  assert.equal(probesShown(120, f('probe', 'active', 'dev'), sum, 200), '');
  assert.equal(probesShown(200, f('', ''), sum, 200), 'Показаны 200 последних проб — уточните фильтры.');
  assert.equal(probesShown(3, f(), null, 200), '');
});
