// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Однострочник `zam init` на «Подключении агента» (2026-12-03): значения без особых символов
// сервер даёт без кавычек — строки sh и PowerShell совпадают и годятся для cmd.exe (он одинарные
// кавычки не снимает), карточка одна; иначе — своя на оболочку.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { INIT_ANY_TITLE, compactCard, initCards, withCompact } from '../src/lib/initCmd.ts';

const same = 'zam init --url http://192.168.0.240:7700 --agent claude --yes';

test('one_card_when_lines_match', () => {
  const cards = initCards({ linux: same, windows: same });
  assert.deepEqual(cards, [{ key: 'init', title: INIT_ANY_TITLE, text: same }]);
  assert.match(INIT_ANY_TITLE, /cmd/);
  const c = compactCard({ linux: same, windows: same });
  assert.equal(c.text, 'zam init --url http://192.168.0.240:7700 --agent claude --compact auto --yes');
  assert.equal(c.two, false);
});

test('two_cards_when_quoting_differs', () => {
  const linux = "zam init --url 'http://h:1/a'\\''b' --agent codex --yes";
  const windows = "zam init --url 'http://h:1/a''b' --agent codex --yes";
  const cards = initCards({ linux, windows });
  assert.deepEqual(
    cards.map((c) => [c.key, c.title, c.text]),
    [
      ['init-linux', 'zam init — Linux, macOS (sh)', linux],
      ['init-win', 'zam init — Windows (PowerShell)', windows],
    ],
  );
  const c = compactCard({ linux, windows });
  assert.equal(c.text, `${withCompact(linux)}\n\n${withCompact(windows)}`);
  assert.equal(c.two, true);
});

test('with_compact_before_yes', () => {
  assert.equal(withCompact('zam init --agent kimi --yes'), 'zam init --agent kimi --compact auto --yes');
  assert.equal(withCompact('zam init --agent kimi'), 'zam init --agent kimi --compact auto');
});
