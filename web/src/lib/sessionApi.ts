// Загружается со страницей сессий, без запросов при открытии оболочки.
import { call, type SessionSnapshot, type SubagentItem, type SessionItem, type UnattributedRow,
  type UsageQuery, type UsageAgg, type ProxyStep } from './api';

function session<T>(id: string, suffix: string, user?: string) {
  return call<T>('GET', `sessions/${encodeURIComponent(id)}${suffix}`, undefined, user);
}

/** Снимок сессии `id`; администратор — пользователя `user`. */
export const sessionPreview = (id: string, user?: string) =>
  session<{ items: ProxyStep[] }>(id, '/steps?preview=true&markdown=true', user);

export const sessionSnapshot = (id: string, user?: string) =>
  session<SessionSnapshot>(id, '/snapshot', user);

/** Итоги субагентов сессии `id` — её потомки (и их субагенты) со снимком итога, свежие первыми,
 * до `limit` (1–500); администратор — пользователя `user`. */
export const sessionSubagents = (id: string, limit: number, user?: string) =>
  session<{ items: SubagentItem[] }>(id, `/subagents?limit=${limit}`, user);

/** Сессия `id` с выданным по событию (`GET /sessions/{id}`; `snapshot_at` в ответе нет);
 * администратор — пользователя `user`. */
export const getSession = (id: string, user?: string) =>
  session<SessionItem>(id, '', user);

/** Свои сессии, свежие первыми, с выданным по событию; `parent` — только субагенты этой сессии и
 * их субагенты (M7 §5.8 п. 1); администратор — пользователя `user`. */
export function listSessions(f: { solution?: string; limit?: number; parent?: string; light?: boolean }, user?: string) {
  const p = new URLSearchParams(f.light ? {} : { tokens: 'true' });
  if (f.solution) p.set('solution', f.solution);
  if (f.limit) p.set('limit', String(f.limit));
  if (f.parent) p.set('parent', f.parent);
  return call<{ items: SessionItem[] }>('GET', `sessions?${p}`, undefined, user);
}

/** Выдача без сессии за `days` суток (1..=366), свежие сутки первыми; администратор —
 * пользователя `user`. */
export const unattributed = (days: number, user?: string) =>
  call<{ items: UnattributedRow[] }>('GET', `sessions/unattributed?days=${days}`, undefined, user);

/** Расход моделей агентов по группам; администратор — пользователя `user`. */
export function getModelUsage(f: UsageQuery, user?: string) {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(f)) if (v !== undefined) p.set(k, v);
  return call<{ from: string; to: string; group: string; items: UsageAgg[] }>('GET', `usage/models?${p}`, undefined, user);
}

/** Шаги сессии `id` с номером больше `since` по возрастанию, до `limit` (1–64, по умолчанию 64);
 * администратор — пользователя `user`. */
export function getSessionSteps(id: string, since?: number, limit?: number, user?: string, markdown = false) {
  const p = new URLSearchParams();
  if (markdown) p.set('markdown', 'true');
  if (since !== undefined) p.set('since_seq', String(since));
  if (limit !== undefined) p.set('limit', String(limit));
  return session<{ items: ProxyStep[] }>(id, `/steps?${p}`, user);
}

/** Последняя квитанция контекста в сессии. */
export type Delivery = {
  epoch: number;
  phase: 'included' | 'interrupted' | 'fallback' | 'opened' | 'applied' | 'verified' | 'preserved';
  age_secs: number;
  elapsed_ms: number;
  gaps: number;
  cost: { total: number; required: number; optional: number; wrapper: number; duplicates: number; omitted: number; required_overflow: boolean };
};
export const contextReceipts = (id: string, user?: string) =>
  session<{ latest: Delivery | null; count?: number }>(id, '/context/receipts', user);

/** Итог всех шагов по модели и агенту. */
export const getSessionUsage = (id: string, user?: string) =>
  session<{ items: UsageAgg[] }>(id, '/usage', user);
