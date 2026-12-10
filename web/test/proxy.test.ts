// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Посредник памяти в WebUI (M9.1 §6.3): разбор ответа о режимах контекста проекта, суммы расхода
// моделей и короткая запись числа токенов.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { AGENT_LABEL, MODE_LABEL, fmtTokens, groupUsage, parseProxySettings, usageTotals } from '../src/lib/proxy.ts';

const GUID = '0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162';
/** Полный ответ `GET /proxy/settings` (как у сервера, `proxy_settings.rs::settings_json`). */
const FULL = {
  solution: GUID,
  default: 'normal',
  agents: { codex: 'normal' },
  modes: { 'claude-code': 'normal', codex: 'normal', 'kimi-code': 'normal' },
  limit_tokens: {},
  available: ['normal', 'limit', 'memory'],
  rev: 2,
};

const usage = (n: number) => ({
  input_fresh: n,
  cache_read: 10 * n,
  cache_write_5m: n,
  cache_write_1h: 2 * n,
  output: 3 * n,
  reasoning: n,
});

test('parse_settings', () => {
  // неполный ответ — null: нет поля, у агента нет режима, режим не из трёх, не объект
  assert.equal(parseProxySettings(undefined), null);
  assert.equal(parseProxySettings([FULL]), null);
  const { modes: _m, ...noModes } = FULL;
  assert.equal(parseProxySettings(noModes), null);
  const { available: _a, ...noAvailable } = FULL;
  assert.equal(parseProxySettings(noAvailable), null);
  assert.equal(parseProxySettings({ ...FULL, modes: { 'claude-code': 'normal', codex: 'normal' } }), null);
  assert.equal(parseProxySettings({ ...FULL, modes: { ...FULL.modes, codex: 'turbo' } }), null);
  assert.equal(parseProxySettings({ ...FULL, rev: '2' }), null);
  // полный — режимы трёх агентов, выбор и режимы этой версии
  const s = parseProxySettings(FULL);
  assert.ok(s);
  assert.deepEqual(s.modes, { 'claude-code': 'normal', codex: 'normal', 'kimi-code': 'normal' });
  assert.deepEqual(Object.keys(s.modes), ['claude-code', 'codex', 'kimi-code']);
  assert.equal(s.default, 'normal');
  assert.deepEqual(s.agents, { codex: 'normal' });
  assert.deepEqual(s.available, ['normal', 'limit', 'memory']);
  assert.equal(s.rev, 2);
  assert.equal(s.solution, GUID);
  // незнакомые агент, режим в `available` и лишние поля ответа отбрасываются
  const t = parseProxySettings({
    ...FULL,
    agents: { codex: 'memory', gemini: 'normal' },
    limit_tokens: { 'claude-code': 120000, gemini: 5 },
    available: ['normal', 'turbo'],
    extra: true,
  });
  assert.ok(t);
  assert.deepEqual(t.agents, { codex: 'memory' });
  assert.deepEqual(t.limit_tokens, { 'claude-code': 120000 });
  assert.deepEqual(t.available, ['normal']);
  assert.equal('extra' in t, false);
  // подписи — дословно из спецификации §6.1
  assert.deepEqual(MODE_LABEL, { normal: 'Обычный', limit: 'Сжатие по лимиту токенов', memory: 'Чистая память' });
  assert.deepEqual(Object.values(AGENT_LABEL), ['Claude Code', 'Codex', 'Kimi Code']);
});

test('usage_totals', () => {
  const rows = [
    { key: '2026-12-07', agent: 'codex', requests: 2, errors: 0, usage: usage(1) },
    { key: '2026-12-08', agent: 'codex', requests: 3, errors: 1, usage: usage(4) },
  ];
  assert.deepEqual(usageTotals(rows), usage(5));
  assert.deepEqual(usageTotals([]), usage(0));
  // поле, которого нет в строке, — 0
  const partial = { input_fresh: 7 } as unknown as ReturnType<typeof usage>;
  assert.deepEqual(usageTotals([{ usage: partial }]), { ...usage(0), input_fresh: 7 });
  // суммы по агенту: запросы, ошибки и расход; порядок — по ключу
  const by = groupUsage(
    [...rows, { key: GUID, agent: 'claude-code', requests: 1, errors: 0, usage: usage(2) }],
    (r) => r.agent,
  );
  assert.deepEqual(
    by.map((g) => [g.key, g.requests, g.errors, g.usage.output]),
    [
      ['claude-code', 1, 0, 6],
      ['codex', 5, 1, 15],
    ],
  );
});

test('fmt_tokens', () => {
  assert.equal(fmtTokens(1234), '1,2 тыс.');
  assert.equal(fmtTokens(3_400_000), '3,4 млн');
  assert.equal(fmtTokens(0), '0');
  assert.equal(fmtTokens(950), '950');
  assert.equal(fmtTokens(1000), '1 тыс.');
  assert.equal(fmtTokens(950_000), '950 тыс.');
  // округление до тысячи единиц — следующая единица
  assert.equal(fmtTokens(999_960), '1 млн');
  assert.equal(fmtTokens(2_500_000_000), '2,5 млрд');
  assert.equal(fmtTokens(Number.NaN), '—');
});
