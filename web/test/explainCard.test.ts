// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// «Объяснить» в «Предложениях» (M7.7, спецификация §13.4, решение 187): кнопка и почему она
// неактивна, ход модели и агента с «Отменой», неудачная попытка строкой (новее объяснения),
// подпись объяснения, кнопки карточки для запроса.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { captionOf, explainView, failureText, offHint, requestButtons, type ExplainStateView, type ExplainWorkView } from '../src/lib/explainCard.ts';

const explanation = {
  about: 'Запись о кэше правил.',
  why: 'Файл изменился через час после записи.',
  actions: [{ button: 'Запись верна', effect: 'пометка снимется' }],
  advice: 'Нажмите «Запись верна».',
  confidence: 'средняя',
  check: ['Есть ли кэш'],
  author_kind: 'model' as const,
  author: 'model:qwen3',
  model: 'qwen3',
  at: '2026-11-29T03:00:00.000000Z',
};

const work = (state: string, extra: Partial<ExplainWorkView> = {}): ExplainWorkView => ({
  id: 'j:01KQ',
  state,
  mode: 'model',
  error_class: null,
  error: null,
  json_errors: null,
  skip_reason: null,
  created_at: '2026-11-29T04:00:00.000000Z',
  ...extra,
});

const st = (extra: Partial<ExplainStateView> = {}): ExplainStateView => ({
  mode: 'model',
  reason: null,
  model: 'qwen3',
  timeout_s: 300,
  daily: { used: 0, limit: 20 },
  explanation: null,
  work: null,
  ...extra,
});

test('сервер без «Объяснить» — блока нет; решённое или без права — без кнопки', () => {
  assert.equal(explainView(undefined, true, true, false), null);
  assert.equal(explainView(st(), false, true, false)!.button, null);
  assert.equal(explainView(st(), true, false, false)!.button, null);
  const v = explainView(st({ explanation }), false, false, false)!;
  assert.equal(v.explanation?.about, 'Запись о кэше правил.');
});

test('кнопка: «Объяснить» / «Объяснить заново», неактивна с подсказкой', () => {
  assert.deepEqual(explainView(st(), true, true, false)!.button, { label: 'Объяснить', disabled: false, hint: 'Объяснит модель qwen3.' });
  assert.equal(explainView(st({ explanation }), true, true, false)!.button!.label, 'Объяснить заново');
  const off = explainView(st({ mode: 'off', reason: 'no_model', model: null }), true, true, false)!.button!;
  assert.equal(off.disabled, true);
  // M8.10 §17.6г: у «Объяснений» своя модель — на вкладке «Локальные модели»
  assert.equal(
    off.hint,
    'Модель для объяснений не выбрана: выберите её на вкладке «Локальные модели» или во «Внутренних работах» выберите исполнителем агента.',
  );
  assert.match(explainView(st({ mode: 'off', reason: null }), true, true, false)!.button!.hint, /выберите исполнителя/);
  assert.equal(offHint('explain_off'), 'Объяснения выключены администратором сервера.');
  const lim = explainView(st({ daily: { used: 20, limit: 20 } }), true, true, false)!.button!;
  assert.equal(lim.disabled, true);
  assert.match(lim.hint, /Предел объяснений на сегодня — 20/);
  assert.match(explainView(st({ mode: 'agent', model: null }), true, true, false)!.button!.hint, /агент/);
});

test('ход: модель отвечает здесь, агент — в очереди; «Отмена» у обоих', () => {
  const busy = explainView(st(), true, true, true)!;
  assert.match(busy.pending!.text, /Объясняет модель qwen3 — ответ придёт не позже чем через 300 с/);
  assert.equal(busy.pending!.cancel, true);
  assert.equal(busy.button!.disabled, true);
  const agent = explainView(st({ mode: 'agent', work: work('queued', { mode: 'agent' }) }), true, true, false)!;
  assert.match(agent.pending!.text, /появится здесь, когда агент возьмёт работу j:01KQ \(сейчас — в очереди\)/);
  assert.match(explainView(st({ mode: 'agent', work: work('running', { mode: 'agent' }) }), true, true, false)!.pending!.text, /Агент готовит/);
});

test('неудачная попытка — строкой, если новее объяснения', () => {
  const failed = work('failed', { error_class: 'bad_json', json_errors: [{ attempt: 1, kind: 'syntax', line: 2, column: 1, detail: null }] });
  assert.match(explainView(st({ work: failed }), true, true, false)!.failure, /Ответ модели не разобран \(ответ 1: ошибка синтаксиса, строка 2, столбец 1\)/);
  // попытка старше объяснения — объяснение без строки неудачи
  const old = { ...failed, created_at: '2026-11-28T00:00:00.000000Z' };
  assert.equal(explainView(st({ work: old, explanation }), true, true, false)!.failure, '');
  assert.equal(failureText(work('cancelled', { error_class: 'user_cancel' })), 'Объяснение отменено.');
  assert.match(failureText(work('failed', { error_class: 'bad_json', error: 'нет about: непустая строка' })), /не по схеме: нет about/);
  assert.match(failureText(work('failed', { error_class: 'limit' })), /предела токенов/);
  assert.match(failureText(work('cancelled', { error_class: 'skip', skip_reason: 'мало фактов' })), /отказался объяснять: мало фактов/);
  assert.match(failureText(work('failed', { error_class: 'unavailable' })), /модель недоступна/);
});

test('подпись: модель — по имени, агент — по сессии', () => {
  assert.equal(captionOf(explanation), 'Объяснение модели qwen3 — проверьте');
  assert.equal(captionOf({ ...explanation, author_kind: 'agent', author: 's-1', model: null }), 'Объяснение агента (сессия s-1) — проверьте');
});

test('кнопки запроса: без пустых и повторов, не больше шести', () => {
  const b = (label: string) => ({ label, consequence: 'последствие' });
  assert.deepEqual(requestButtons([b('A'), null, b(''), b('A'), undefined, b('B')]).map((x) => x.label), ['A', 'B']);
  assert.equal(requestButtons(Array.from({ length: 9 }, (_, i) => b(`K${i}`))).length, 6);
});
