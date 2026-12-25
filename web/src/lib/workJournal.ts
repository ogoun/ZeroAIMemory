import type { ProxyStep, SessionItem, SessionSnapshot } from './api';

export type WorkEntry = {
  session: SessionItem;
  first?: ProxyStep;
  snap?: SessionSnapshot;
  incomplete: boolean;
};

export function topSessions(items: SessionItem[], solution: string) {
  return items.filter(s => s.solution?.toLowerCase() === solution.toLowerCase() &&
    s.agent === 'zero-agent' && s.agent_type === 'top' && !s.parent_id);
}

// Treat a branch ID as an opaque grouping key. It is never a URL or a
// source of permissions. Old clients used a literal "1" for every turn.
export function groupWork(rows: WorkEntry[]) {
  const groups = new Map<string, WorkEntry[]>();
  for (const row of rows) {
    const { session, first } = row;
    const branch = first?.agent === 'zero-agent' ? first.turn_key : null;
    const id = branch && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(branch) ? branch : session.id;
    const key = JSON.stringify([session.solution, session.area, id]);
    const group = groups.get(key) ?? [];
    group.push(row);
    groups.set(key, group);
  }
  return Array.from(groups.values());
}

export function workTitle(rows: WorkEntry[]) {
  for (const { first, snap } of [...rows].reverse()) {
    const text = first?.prompt?.trim() || snap?.data.prompts[0]?.trim();
    const summary = snap?.data.compact_summary ?? '';
    const card = summary.match(/^Selected memory task (.+)$/m)?.[1]
      .replace(/^(?:ZeroAIMemory:\s*)?(?:\[[^\]]+\]\s*)?/, '').split(/\s+— (?:далее|next):/i)[0];
    const goal = summary.match(/^Goal (.+)$/m)?.[1];
    for (const candidate of [text, card, goal]) {
      if (candidate && !/^(?:продолжай|продолжи|continue|resume)[.!\s]*$/iu.test(candidate)) {
        return candidate.split(/\r?\n/)[0].slice(0, 180);
      }
    }
  }
  return rows[0].session.id;
}
