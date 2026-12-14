// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Разбор и сборка адресов WebUI (`src/lib/router.ts`): маршрут вкладки «Локальные модели»
// (`#/models`, у администратора `#/models?user=<id>`; M8.10 §17.6г п. 7) и соседний «Внутренних
// работ» — тем же правилом. Роутер при загрузке читает `location`, `history` и подписывается на
// `window`: заглушки ставятся до динамического импорта модуля.
import assert from 'node:assert/strict';
import { test } from 'node:test';

const g = globalThis as Record<string, unknown>;
g.window = { addEventListener: () => {}, confirm: () => true };
g.location = { hash: '#/', href: 'http://zam.local/#/' };
g.history = { state: null, replaceState: (s: unknown) => ((g.history as { state: unknown }).state = s) };

const { parse, href } = await import('../src/lib/router.ts');

test('models_route', () => {
  assert.deepEqual(parse('#/models'), { name: 'models', user: null });
  assert.deepEqual(parse('models'), { name: 'models', user: null });
  assert.deepEqual(parse('#/models?user=01M95P000000000000000000AA'), { name: 'models', user: '01M95P000000000000000000AA' });
  // пустой `?user=` — своя страница; лишний сегмент — неизвестный адрес
  assert.deepEqual(parse('#/models?user='), { name: 'models', user: null });
  assert.deepEqual(parse('#/models/x'), { name: 'home', user: null });
  assert.equal(href({ name: 'models' }), '#/models');
  assert.equal(href({ name: 'models', user: null }), '#/models');
  assert.equal(href({ name: 'models', user: 'u1' }), '#/models?user=u1');
  // id с особыми символами — в percent-encoding и обратно без потерь
  assert.equal(href({ name: 'models', user: 'a b&c' }), '#/models?user=a%20b%26c');
  assert.deepEqual(parse(href({ name: 'models', user: 'a b&c' })), { name: 'models', user: 'a b&c' });
});

test('team_routes', () => {
  assert.deepEqual(parse('#/team'), { name: 'team' });
  assert.equal(href({ name: 'team' }), '#/team');
  assert.deepEqual(parse('#/admin/team'), { name: 'adminteam' });
  assert.equal(href({ name: 'adminteam' }), '#/admin/team');
});

test('works_route_unchanged', () => {
  assert.deepEqual(parse('#/works'), { name: 'works', user: null });
  assert.deepEqual(parse('#/works?user=u1'), { name: 'works', user: 'u1' });
  assert.equal(href({ name: 'works', user: 'u1' }), '#/works?user=u1');
  assert.deepEqual(parse('#/agent-setup'), { name: 'agentsetup' });
});
