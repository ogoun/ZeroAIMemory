// Чипы статусов журналов «Вопросы» и «Словарь» (M8.7, правило счётчиков WebUI — ТЗ §15.1): набор
// чипов, статусы каждого, число чипа по ответу `GET …/entries/counts?kind=<вид>` и надпись пустой
// ленты. Чип «Все» (`statuses: []`) — без фильтра статуса, по умолчанию: лента показывает все живые
// записи, столько же, сколько число журнала в полосе и дереве; его число — сумма прочих чипов.
// Чипы «Идей» — свои (`ideaButtons.ts`: «Активные» объединяет несколько статусов). Вёрстка —
// `StatusChips.svelte`. Модуль без runtime-импортов: его читает `node --test`
// (`web/test/statusChips.test.ts`).
import type { EntryStatus } from './api';

/** Чип статусов ленты: id, подпись, статусы (пусто — все) и надпись пустой ленты. */
export interface ChipDef {
  id: string;
  title: string;
  statuses: EntryStatus[];
  empty: string;
}

/** Id чипа «Все» — с ним журнал открывается. */
export const ALL_CHIP = 'all';

/** «Вопросы» (статусы вопроса — `open`, `answered`, `obsolete`): «Без ответа» — открытые, на
 * которые ещё можно ответить (то же число — метка «без ответа N» у журнала в полосе и дереве). */
export const QUESTION_CHIPS: ChipDef[] = [
  { id: 'open', title: 'Без ответа', statuses: ['open'], empty: 'Вопросов без ответа нет.' },
  { id: 'answered', title: 'Отвеченные', statuses: ['answered'], empty: 'Отвеченных вопросов нет.' },
  { id: 'obsolete', title: 'Неактуальные', statuses: ['obsolete'], empty: 'Неактуальных вопросов нет.' },
  { id: ALL_CHIP, title: 'Все', statuses: [], empty: 'Вопросов нет.' },
];

/** «Словарь» (статусы термина — `active`, `superseded`, `retracted`): словарь агента и подсказки
 * псевдонимов — только действующие; заменённые и отозванные — история, в ленте приглушены. */
export const TERM_CHIPS: ChipDef[] = [
  { id: 'active', title: 'Действующие', statuses: ['active'], empty: 'Действующих терминов нет.' },
  { id: 'superseded', title: 'Заменённые', statuses: ['superseded'], empty: 'Заменённых терминов нет.' },
  { id: 'retracted', title: 'Отозванные', statuses: ['retracted'], empty: 'Отозванных терминов нет.' },
  { id: ALL_CHIP, title: 'Все', statuses: [], empty: 'Терминов нет.' },
];

const find = (defs: readonly ChipDef[], id: string): ChipDef | undefined => defs.find((c) => c.id === id);

/** Статусы чипа `id` (у «Все» и неизвестного — пусто: без фильтра). */
export const chipStatuses = (defs: readonly ChipDef[], id: string): EntryStatus[] => find(defs, id)?.statuses ?? [];

/** Все статусы набора (статусы чипов, кроме «Все»). */
const allStatuses = (defs: readonly ChipDef[]): EntryStatus[] => defs.flatMap((c) => c.statuses);

/** Число чипа `id` по ответу `entries/counts`: сумма его статусов, у «Все» — всех статусов набора. */
export function chipTotal(defs: readonly ChipDef[], id: string, counts: Partial<Record<EntryStatus, number>>): number {
  const c = find(defs, id);
  const ss = c && c.statuses.length ? c.statuses : allStatuses(defs);
  return ss.reduce((n, s) => n + (counts[s] ?? 0), 0);
}

/** Чипы для `StatusChips`: подписи и числа (`counts` нет — без чисел). */
export const chipsOf = (defs: readonly ChipDef[], counts: Partial<Record<EntryStatus, number>> | null) =>
  defs.map((c) => ({ id: c.id, title: c.title, count: counts ? chipTotal(defs, c.id, counts) : undefined }));

/** Надпись пустой ленты чипа `id`. */
export const chipEmpty = (defs: readonly ChipDef[], id: string): string => find(defs, id)?.empty ?? find(defs, ALL_CHIP)?.empty ?? '';

/** Запись со статусом `status` видна в ленте чипа `id`. */
export const chipHas = (defs: readonly ChipDef[], id: string, status: EntryStatus | null | undefined): boolean => {
  const ss = chipStatuses(defs, id);
  return ss.length === 0 || (!!status && ss.includes(status));
};
