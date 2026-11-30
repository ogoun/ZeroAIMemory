// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Очистка истории в WebUI (M8.2 §2): проверка формы, запрос (одно условие, виды в порядке формы,
// дата — начало местного дня), ключ предпросмотра, сумма итога и строка условия.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { condText, dayStartIso, formError, kindCount, requestKey, requestOf, totalOf, userKinds, type PurgeForm } from '../src/lib/purge.ts';

const base: PurgeForm = { user: '', kinds: ['trash'], mode: 'keep', date: '', keep: '10' };

test('purge_form_errors', () => {
  assert.equal(formError(base), null);
  assert.match(formError({ ...base, kinds: [] }) ?? '', /Выберите/);
  assert.match(formError({ ...base, mode: 'before' }) ?? '', /дату/);
  assert.equal(formError({ ...base, mode: 'before', date: '2026-11-01' }), null);
  for (const keep of ['', '-1', '1.5', 'abc', '1000001']) {
    assert.match(formError({ ...base, keep }) ?? '', /целое/, keep);
  }
  assert.equal(formError({ ...base, keep: ' 0 ' }), null);
  // поле type="number" отдаёт число, пустое — null
  assert.equal(formError({ ...base, keep: 5 }), null);
  assert.match(formError({ ...base, keep: null }) ?? '', /целое/);
  assert.equal(requestOf({ ...base, keep: 7 }).keep_last, 7);
});

test('purge_request_one_condition', () => {
  // виды — в порядке формы, без повторов условия; пользователь «все» — null
  const r = requestOf({ ...base, kinds: ['audit', 'revisions', 'trash'], keep: '3' });
  assert.deepEqual(r, { user: null, kinds: ['revisions', 'trash', 'audit'], keep_last: 3 });
  const d = requestOf({ ...base, user: 'u1', mode: 'before', date: '2026-11-01' });
  assert.equal(d.user, 'u1');
  assert.equal(d.keep_last, undefined);
  // начало местного дня
  assert.equal(d.before, new Date(2026, 10, 1).toISOString());
  assert.equal(dayStartIso('01.11.2026'), null);
  // ключ: порядок видов не важен, условие и пользователь — важны
  assert.equal(requestKey(r), requestKey({ ...r, kinds: ['audit', 'trash', 'revisions'] }));
  assert.notEqual(requestKey(r), requestKey({ ...r, keep_last: 4 }));
  assert.notEqual(requestKey(r), requestKey({ ...r, user: 'u2' }));
});

test('purge_result_totals', () => {
  const res = {
    dry_run: true,
    user: null,
    kinds: ['revisions', 'audit'] as ('revisions' | 'audit')[],
    before: null,
    keep_last: 2,
    totals: { revisions: 5, audit: 7 },
    users: [],
    system: { audit: 7, error: null },
  };
  assert.equal(totalOf(res), 12);
  assert.deepEqual(userKinds(res), ['revisions']);
  assert.equal(condText(res), 'оставить 2 последних');
  assert.match(condText({ before: '2026-11-01T00:00:00Z' }), /^старше \d{2}\.\d{2}\.2026$/);
  // единица: у корзины — объекты, у остальных — строки
  assert.equal(kindCount('trash', 1), '1 объект');
  assert.equal(kindCount('trash', 5), '5 объектов');
  assert.equal(kindCount('revisions', 2), '2 строки');
  assert.equal(kindCount('audit', 21), '21 строка');
});
