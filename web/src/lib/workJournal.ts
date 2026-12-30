import type { ProxyStep, SessionItem, SessionSnapshot } from './api';

export type WorkEntry = {
  session: SessionItem;
  first?: ProxyStep;
  latest?: ProxyStep;
  snap?: SessionSnapshot;
  incomplete: boolean;
};

// An observed state is a display hint. It grants no permissions and never
// changes the task status. Match a full runtime record, not prose in a prompt.
export function workState(snap?: SessionSnapshot, task?: string) {
  if (!snap || snap.agent !== 'zero-agent' || !snap.session_id.startsWith('za-')) return;
  const lines = (snap.data.compact_summary ?? '').split(/\r?\n/);
  const marker = /^Work [0-9a-f-]{36}(?: previous s:za-[0-9a-f-]+)? · (\w+) (\w*) · turn \d+$/i;
  let index = lines.length - 1;
  while (index >= 0 && !marker.test(lines[index])) index--;
  if (index < 0) return;
  const match = lines[index].match(marker)!;
  const id = lines[index+1]?.match(/^Work task (?:k:)?([0-9A-Z]{26}) · observed revision \d+$/i)?.[1];
  if (task && id?.toUpperCase() !== task.replace(/^k:/i,'').toUpperCase()) return;
  const waiting = match[1] === 'paused' && ['needs_input','needs_approval','approval_required'].includes(match[2]);
  return { waiting, approval: match[2].includes('approval'), state: match[1], at: snap.taken_at, id,
    pending: lines.slice(0,index).reverse().find(line => line.startsWith('Open steps '))?.slice(11),
    next: lines.slice(0,index).reverse().find(line => line.startsWith('Next '))?.slice(5),
    subject: lines.slice(index+1).find(line => /^(Goal|Follow-up) /.test(line))?.replace(/^\S+ /,'') };
}

export function topSessions(items: SessionItem[], solution: string) {
  return items.filter(s => s.solution?.toLowerCase() === solution.toLowerCase() &&
    s.agent === 'zero-agent' && s.agent_type === 'top' && !s.parent_id);
}

// Treat a branch ID as an opaque grouping key. It is never a URL or a
// source of permissions. Old clients used a literal "1" for every turn.
export function workKey({session,first}:WorkEntry) {
  const branch = first?.agent === 'zero-agent' ? first.turn_key : null;
  const id = branch && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(branch) ? branch : session.id;
  return JSON.stringify([session.solution, session.area, id]);
}
export function groupWork(rows: WorkEntry[]) {
  const groups = new Map<string, WorkEntry[]>();
  for (const row of rows) {
    const key = workKey(row);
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
