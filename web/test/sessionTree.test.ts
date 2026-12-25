// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Группировка сессий страницы «Сессии» (M7.2 §5.8 п. 3, ревью задачи 9 — Minor 1, 2, 5): субагенты
// под сессией верхнего уровня, внук — под тем же корнем, самоссылка и цикл не прячут сессию, окно
// списка и предел ответа — признак неполного числа.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  SILENT_END_HOURS,
  descendantsOf,
  groupSessions,
  maybePartial,
  rootOf,
  sessionEnd,
  type TreeSession,
} from '../src/lib/sessionTree.ts';
import { groupWork, topSessions, workTitle, type WorkEntry } from '../src/lib/workJournal.ts';

test('work separates projects, areas, legacy and parallel conversations', () => {
  const branch = '019b37bf-250b-7518-be12-0ec2c480221b';
  function make(id: string, key: string, area = 'a', prompt = 'continue'): WorkEntry {
    return { session: { id, agent: 'zero-agent', solution: 'one', agent_type: 'top', area },
      first: { agent: 'zero-agent', turn_key: key, prompt }, incomplete: false } as WorkEntry;
  }
  const rows = [make('r2', branch), make('r1', branch, 'a', 'original goal'), make('r3', branch, 'b'),
    make('r4', '1'), make('r5', '1'), make('r6', branch.replace('019b','019c'))];
  const groups = groupWork(rows);
  assert.equal(groups.length, 5);
  assert.equal(workTitle(groups[0]), 'original goal');
  const resume = make('r7', branch, 'a', 'Продолжай!');
  resume.snap = { data: { prompts: ['Продолжай!'], compact_summary:
    'Selected memory task ZeroAIMemory: [in_progress] Проверка отчёта — далее: Сверить итог\nGoal Продолжай!' } } as WorkEntry['snap'];
  assert.equal(workTitle([resume]), 'Проверка отчёта');
  assert.equal(workTitle([rows[0]]), 'r2');
  const ok = rows[0].session;
  assert.deepEqual(topSessions([ok, { ...ok, agent: 'other' }, { ...ok, solution: 'two' },
    { ...ok, parent_id: 'p' }, { ...ok, agent_type: 'child' }], 'one'), [ok]);
});

/** Сессия: id, родитель, начало и последнее обращение (минуты от 00:00 одной даты). */
function s(id: string, parent: string | null, start: number, last = start): TreeSession {
  const at = (m: number) => `2026-11-22T${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}:00.000000Z`;
  return { id, parent_id: parent, started_at: at(start), last_seen_at: at(last) };
}

const ids = (list: TreeSession[]) => list.map((x) => x.id);

test('sessions_group_subagents_under_parent', () => {
  // список — свежие первыми, как у сервера
  const items = [s('p:a2', 'p', 30, 40), s('p:a1', 'p', 20, 35), s('p', null, 10, 50), s('q', null, 5, 8)].sort(
    (a, b) => (a.last_seen_at < b.last_seen_at ? 1 : -1),
  );
  const g = groupSessions(items);
  assert.deepEqual(ids(g.top), ['p', 'q']);
  assert.deepEqual(ids(g.children.get('p') ?? []), ['p:a2', 'p:a1']);
  assert.equal(g.children.get('q'), undefined);
});

test('sessions_grandchild_and_orphan_not_lost', () => {
  // внук — под корнем `p`; субагент, чей родитель вне списка, — на верхнем уровне
  const items = [s('p', null, 10, 50), s('p:a1', 'p', 20, 40), s('p:a1:c1', 'p:a1', 25, 30), s('o:a1', 'o', 1, 2)];
  const g = groupSessions(items);
  assert.deepEqual(ids(g.top), ['p', 'o:a1']);
  assert.deepEqual(ids(g.children.get('p') ?? []), ['p:a1', 'p:a1:c1']);
  // каждая сессия — ровно в одном месте
  const placed = [...ids(g.top), ...[...g.children.values()].flatMap(ids)].sort();
  assert.deepEqual(placed, ids(items).sort());
});

test('sessions_self_parent_and_cycle_stay_top', () => {
  const items = [s('loop', 'loop', 1), s('x', 'y', 2), s('y', 'x', 3), s('x:k', 'x', 4)];
  const byId = new Map(items.map((x) => [x.id, x] as const));
  assert.equal(rootOf(items[0], byId), 'loop');
  const g = groupSessions(items);
  // самоссылка — не своя группа; цикл — обе сессии наверху, потомок цикла не пропадает
  assert.deepEqual(ids(g.top).sort(), ['loop', 'x', 'x:k', 'y']);
  assert.equal(g.children.get('loop'), undefined);
  const placed = [...ids(g.top), ...[...g.children.values()].flatMap(ids)].sort();
  assert.deepEqual(placed, ids(items).sort());
});

test('sessions_fetched_complete_group_without_repeats', () => {
  const items = [s('p', null, 10, 50), s('p:a1', 'p', 20, 40)];
  // `?parent=p`: тот же a1, a2 вне окна, внук; сам `p` (самоссылка на сервере) — не в группе
  const fetched = { p: [s('p:a1', 'p', 20, 40), s('p:a2', 'p', 11, 12), s('p:a1:c1', 'p:a1', 21, 45), s('p', 'p', 10, 50)] };
  const g = groupSessions(items, fetched);
  assert.deepEqual(ids(g.children.get('p') ?? []), ['p:a1:c1', 'p:a1', 'p:a2']);
  // карточка: у верхнего уровня — группа, у прочей сессии — только дочитанное, без неё самой
  assert.deepEqual(ids(descendantsOf('p', g, fetched)), ['p:a1:c1', 'p:a1', 'p:a2']);
  assert.deepEqual(ids(descendantsOf('p:a1', g, { 'p:a1': [s('p:a1', 'p:a1', 1), s('p:a1:c1', 'p:a1', 21)] })), ['p:a1:c1']);
  assert.deepEqual(descendantsOf('p:a1', g, {}), []);
});

test('sessions_fetched_moves_top_descendants_under_root', () => {
  // внук в окне, его родитель `p:a1` — вне окна: без дочитанного внук наверху; по ответу сервера
  // (`?parent=p`: `p:a1`, `p:a1:c1`) — оба в группе `p`, как у сервера и `zam --subagents`
  const items = [s('p', null, 10, 50), s('p:a1:c1', 'p:a1', 25, 30)];
  assert.deepEqual(ids(groupSessions(items).top), ['p', 'p:a1:c1']);
  const fetched = { p: [s('p:a1', 'p', 20, 40), s('p:a1:c1', 'p:a1', 25, 30)] };
  const g = groupSessions(items, fetched);
  assert.deepEqual(ids(g.top), ['p']);
  assert.deepEqual(ids(g.children.get('p') ?? []), ['p:a1', 'p:a1:c1']);
  assert.equal(descendantsOf('p', g, fetched).length, 2);
  // участник цикла: `?parent=x` — `x:k` и `y`; оба переходят под `x`, ни одна сессия не теряется
  const cyc = [s('x', 'y', 2), s('y', 'x', 3), s('x:k', 'x', 4)];
  const gx = groupSessions(cyc, { x: [s('x:k', 'x', 4), s('y', 'x', 3)], y: [s('x', 'y', 2), s('x:k', 'x', 4)] });
  assert.deepEqual(ids(gx.top), ['x']);
  assert.deepEqual(ids(gx.children.get('x') ?? []), ['x:k', 'y']);
  const placed = [...ids(gx.top), ...[...gx.children.values()].flatMap(ids)].sort();
  assert.deepEqual(placed, ids(cyc).sort());
  // перенесённая сессия уносит свою группу: у `q` в окне свой субагент `q:z`
  const withGroup = [s('p', null, 10, 50), s('q', 'p:a1', 20, 45), s('q:z', 'q', 21, 44)];
  const gq = groupSessions(withGroup, { p: [s('p:a1', 'p', 15, 16), s('q', 'p:a1', 20, 45), s('q:z', 'q', 21, 44)] });
  assert.deepEqual(ids(gq.top), ['p']);
  assert.deepEqual(ids(gq.children.get('p') ?? []), ['q', 'q:z', 'p:a1']);
  assert.equal(gq.children.get('q'), undefined);
});

test('sessions_partial_count_at_window_edge', () => {
  const items = [s('new', null, 100, 120), s('old', null, 10, 90), s('mid', null, 60, 95)];
  // окно не полное — числа точные
  assert.equal(maybePartial(items[1], items, 200, undefined, 500), false);
  // окно полное (предел 3): самое старое обращение — 90; `old` начат в 10 — его субагенты могли
  // остаться за окном, `new` начат в 100 — нет
  assert.equal(maybePartial(items[1], items, 3, undefined, 500), true);
  assert.equal(maybePartial(items[0], items, 3, undefined, 500), false);
  // дочитанные — точные, если ответ не в пределе сервера
  assert.equal(maybePartial(items[1], items, 3, [s('old:a', 'old', 11)], 500), false);
  assert.equal(maybePartial(items[1], items, 3, [s('old:a', 'old', 11), s('old:b', 'old', 12)], 2), true);
});

test('session_end_computed', () => {
  const now = Date.parse('2026-12-03T12:00:00Z');
  const at = (last: string, ended: string | null = null) => ({ last_seen_at: last, ended_at: ended });
  assert.equal(sessionEnd(at('2026-12-01T11:00:00.000000Z', '2026-12-01T11:00:00.000000Z'), now), 'ended');
  // больше 24 ч без событий и без сигнала конца (микросекунды сервера разбираются)
  assert.equal(sessionEnd(at('2026-12-02T11:59:59.500000Z'), now), 'silent');
  // ровно 24 ч и свежее — без пометки; нечитаемое время — без пометки
  assert.equal(sessionEnd(at('2026-12-02T12:00:00.000000Z'), now), null);
  assert.equal(sessionEnd(at('2026-12-03T11:00:00.000000Z'), now), null);
  assert.equal(sessionEnd(at('?'), now), null);
  assert.equal(SILENT_END_HOURS, 24);
});
