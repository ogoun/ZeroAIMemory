// Посредник памяти в WebUI (M9.1 §6.3, признак `memory_proxy`): подписи режимов контекста проекта,
// агентов и классов запроса, разбор ответа `GET /proxy/settings` и `PUT /solutions/{guid}/proxy`,
// суммы расхода моделей и короткая запись числа токенов. Чистые функции «Решения → Контекст
// агентов» (`components/ProxyModes.svelte`) и расхода моделей на «Сессиях»
// (`components/ModelUsage.svelte`); REST — `api.ts`.
// Модуль без DOM и без runtime-импортов: его читает `node --test` (`web/test/proxy.test.ts`).
import type { ProxyAgent, ProxyMode, ProxySettings, Usage, UsageAgg } from './api';

/** Режимы в порядке выбора (как у сервера, `zam_core::proxy::ProxyMode`). */
export const PROXY_MODES: ProxyMode[] = ['normal', 'limit', 'memory'];
/** Агенты посредника в порядке строк (`zam_core::proxy::AGENTS`). */
export const PROXY_AGENTS: ProxyAgent[] = ['claude-code', 'codex', 'kimi-code'];

/** Режим словами (§6.1). */
export const MODE_LABEL: Record<ProxyMode, string> = {
  normal: 'Обычный',
  limit: 'Сжатие по лимиту токенов',
  memory: 'Чистая память',
};

/** Агент словами. */
export const AGENT_LABEL: Record<ProxyAgent, string> = {
  'claude-code': 'Claude Code',
  codex: 'Codex',
  'kimi-code': 'Kimi Code',
};

/** Пояснение к режиму вне `available`: виден, но недоступен. */
export const UNAVAILABLE_TEXT = 'недоступен в этой версии сервера';

/** Класс запроса словами (§7.3); незнакомый — как есть. */
export const CLASS_LABEL: Record<string, string> = {
  main: 'основной',
  subagent: 'субагент',
  auxiliary: 'служебный',
  compaction: 'сжатие истории',
};

/** Агент словами: известный — по `AGENT_LABEL`, незнакомый — как есть. */
export const agentLabel = (a: string): string => AGENT_LABEL[a as ProxyAgent] ?? a;

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const isMode = (v: unknown): v is ProxyMode => typeof v === 'string' && (PROXY_MODES as string[]).includes(v);

/**
 * Ответ `GET /proxy/settings` (и `PUT /solutions/{guid}/proxy`) → `ProxySettings`. Неполный ответ
 * (нет поля, у агента нет действующего режима, режим не из трёх) — `null`. Замены и лимиты берутся
 * только у трёх агентов; `available` — только известные режимы.
 */
export function parseProxySettings(v: unknown): ProxySettings | null {
  if (!isObj(v) || !isObj(v.modes) || !isObj(v.agents) || !isObj(v.limit_tokens)) return null;
  if (typeof v.solution !== 'string' || !isMode(v.default) || typeof v.rev !== 'number') return null;
  if (!Array.isArray(v.available)) return null;
  const modes = {} as Record<ProxyAgent, ProxyMode>;
  const agents: ProxySettings['agents'] = {};
  const limits: ProxySettings['limit_tokens'] = {};
  for (const a of PROXY_AGENTS) {
    const m = v.modes[a];
    if (!isMode(m)) return null;
    modes[a] = m;
    const o = v.agents[a];
    if (isMode(o)) agents[a] = o;
    const n = v.limit_tokens[a];
    if (typeof n === 'number' && Number.isFinite(n)) limits[a] = n;
  }
  return {
    solution: v.solution,
    default: v.default,
    agents,
    modes,
    limit_tokens: limits,
    available: v.available.filter(isMode),
    rev: v.rev,
  };
}

/** Поля расхода. */
const USAGE_KEYS: (keyof Usage)[] = ['input_fresh', 'cache_read', 'cache_write_5m', 'cache_write_1h', 'output', 'reasoning'];

/** Нулевой расход. */
export const zeroUsage = (): Usage => ({
  input_fresh: 0,
  cache_read: 0,
  cache_write_5m: 0,
  cache_write_1h: 0,
  output: 0,
  reasoning: 0,
});

/** Сумма расхода строк (агрегатов `GET /usage/models` или шагов сессии) поле к полю; нет поля — 0.
 * Параметр — любые строки с `usage` **[решение исполнителя M9.1]**: та же сумма и для итога
 * шагов. */
export function usageTotals(rows: readonly { usage: Usage }[]): Usage {
  const t = zeroUsage();
  for (const r of rows) for (const k of USAGE_KEYS) t[k] += Number(r.usage?.[k]) || 0;
  return t;
}

/** Запись в кэш — на 5 минут и на 1 час вместе. */
export const cacheWrite = (u: Usage): number => u.cache_write_5m + u.cache_write_1h;

/**
 * Суммы строк по ключу `keyOf` (например, по агенту): запросы, ошибки и расход; порядок — по ключу.
 * `key` и `agent` итоговой строки — ключ группы и агент первой её строки.
 */
export function groupUsage(rows: readonly UsageAgg[], keyOf: (r: UsageAgg) => string): UsageAgg[] {
  const m = new Map<string, UsageAgg>();
  for (const r of rows) {
    const k = keyOf(r);
    const g = m.get(k) ?? { key: k, agent: r.agent, requests: 0, errors: 0, usage: zeroUsage() };
    g.requests += r.requests;
    g.errors += r.errors;
    g.usage = usageTotals([g, r]);
    m.set(k, g);
  }
  return [...m.values()].sort((a, b) => a.key.localeCompare(b.key));
}

/** Единицы короткой записи, от большей. */
const UNITS: [number, string][] = [
  [1e9, 'млрд'],
  [1e6, 'млн'],
  [1e3, 'тыс.'],
];

/** Число с одним знаком после запятой по-русски: «1,2», «12», «1 234». */
const dec = (n: number): string => n.toLocaleString('ru-RU', { maximumFractionDigits: 1 });

/**
 * Число токенов коротко: до тысячи — как есть («950»), дальше — в наибольшей единице, не большей
 * числа, с одним знаком после запятой: `1234 → «1,2 тыс.»`, `3_400_000 → «3,4 млн»`. Округление до
 * 1000 единиц переходит к следующей: `999_960 → «1 млн»`.
 */
export function fmtTokens(n: number): string {
  if (!Number.isFinite(n)) return '—';
  const a = Math.abs(n);
  if (Math.round(a) < 1000) return dec(Math.round(n));
  let i = UNITS.findIndex(([d]) => a >= d);
  if (i < 0) i = UNITS.length - 1;
  const at = (j: number) => Math.round((n / UNITS[j][0]) * 10) / 10;
  let v = at(i);
  if (Math.abs(v) >= 1000 && i > 0) v = at(--i);
  return `${dec(v)} ${UNITS[i][1]}`;
}
