// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Колонка «Доступ» списка токенов (M8.2 §1.5).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { tokenScopeText } from '../src/lib/tokenScope.ts';

test('token_scope_text', () => {
  // «всё»: `null` и нет поля (старый сервер)
  assert.equal(tokenScopeText(null), 'всё');
  assert.equal(tokenScopeText(undefined), 'всё');
  const a = { guid: '0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a01', name: 'Альфа' };
  const gone = { guid: '0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a02', name: null };
  assert.equal(tokenScopeText({ solutions: [a], knowledge: false }), 'Альфа');
  assert.equal(tokenScopeText({ solutions: [a, gone], knowledge: true }), `Альфа, ${gone.guid} + Knowledge`);
  assert.equal(tokenScopeText({ solutions: [], knowledge: true }), 'Knowledge');
  assert.equal(tokenScopeText({ solutions: [], knowledge: false }), '—');
});
