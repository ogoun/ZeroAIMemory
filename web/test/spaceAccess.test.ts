// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Право сессии в пространстве (M7.7, спецификация §13.6): участнику `ro` действия записи не видны.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { READ_ONLY_LINE, readOnlyHint, spaceRight, writable } from '../src/lib/spaceAccess.ts';

test('spaceRight: своё, участник rw и ro, администратор', () => {
  assert.equal(spaceRight({ role: 'personal' }, 'rw'), 'owner');
  assert.equal(spaceRight({ role: 'owner' }, 'rw'), 'owner');
  assert.equal(spaceRight({ role: 'member', access: 'rw' }, 'rw'), 'rw');
  assert.equal(spaceRight({ role: 'member', access: 'ro' }, 'rw'), 'ro');
  // режим участника неизвестен — запись закрыта
  assert.equal(spaceRight({ role: 'member' }, 'rw'), 'ro');
  assert.equal(spaceRight({ role: 'member', access: null }, 'rw'), 'ro');
  // администратор пишет и в чужом решении пользователя (сервер: роль Admin)
  assert.equal(spaceRight({ role: 'member', access: 'ro' }, 'admin'), 'admin');
  assert.equal(spaceRight({ role: 'personal' }, 'admin'), 'admin');
  assert.equal(spaceRight({ role: 'team', team_role: 'moderate' }, 'rw'), 'rw');
  assert.equal(spaceRight({ role: 'team', team_role: 'write' }, 'rw'), 'ro');
  assert.equal(spaceRight({ role: 'team', team_role: 'read' }, 'rw'), 'ro');
  // токен `ro` (не сессия WebUI) — только чтение везде
  assert.equal(spaceRight({ role: 'owner' }, 'ro'), 'ro');
  // старый ответ без `role` — своё
  assert.equal(spaceRight({}, 'rw'), 'owner');
});

test('spaceRight/writable: пространство не известно — не писать', () => {
  assert.equal(spaceRight(null, 'rw'), null);
  assert.equal(spaceRight(undefined, 'admin'), null);
  assert.equal(writable(null), false);
  assert.equal(writable('ro'), false);
  assert.equal(writable('rw'), true);
  assert.equal(writable('owner'), true);
  assert.equal(writable('admin'), true);
});

test('readOnlyHint: у кого просить запись — словами кнопки владельца', () => {
  assert.equal(READ_ONLY_LINE, 'Только чтение: доступ выдан владельцем решения');
  assert.equal(
    readOnlyHint('admin'),
    'Только чтение: доступ выдан владельцем решения (admin). Чтобы писать, попросите владельца разрешить запись.',
  );
  assert.equal(
    readOnlyHint('  '),
    'Только чтение: доступ выдан владельцем решения. Чтобы писать, попросите владельца разрешить запись.',
  );
  assert.equal(readOnlyHint(null), readOnlyHint(''));
});
