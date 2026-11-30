// Очистка истории (M8.2 §2): виды и их подписи, проверка формы, запрос и сверка предпросмотра —
// чистые функции страницы «Администрирование → Очистка» (`routes/Purge.svelte`; тесты —
// `test/purge.test.ts`).
import type { PurgeKind, PurgeRequest, PurgeResult } from './api';
import { countText, type Forms } from './plural.ts';

/** Опрос `GET /admin/purge`, пока идёт очистка, мс. */
export const PURGE_POLL_MS = 1500;

/** Предел «оставить N последних» (как у сервера). */
export const KEEP_LAST_MAX = 1_000_000;

/** Виды в порядке формы: подпись и что именно удаляется. */
export const PURGE_KINDS: { kind: PurgeKind; title: string; hint: string }[] = [
  { kind: 'revisions', title: 'Версии заметок', hint: 'старые ревизии заметок; текущая остаётся' },
  { kind: 'entry_revisions', title: 'Версии записей журналов', hint: 'старые ревизии записей; текущая остаётся' },
  { kind: 'vault_revisions', title: 'Версии Vault', hint: 'старые шифротексты записей Vault; текущий остаётся' },
  {
    kind: 'trash',
    title: 'Корзина',
    hint: 'заметки, записи и элементы Vault из корзины — навсегда, с ревизиями, вложениями, связями и индексом',
  },
  {
    kind: 'usage',
    title: 'Счётчики показов',
    hint: 'показы, оценки и открытия подсказок (по ним считаются «Шумные» и порядок подсказок)',
  },
  { kind: 'audit', title: 'Журнал аудита', hint: 'вся системная база, не по пользователю; строки об очистках остаются' },
];

export const kindTitle = (k: PurgeKind): string => PURGE_KINDS.find((x) => x.kind === k)?.title ?? k;

const OBJECT_FORMS: Forms = ['объект', 'объекта', 'объектов'];
const ROW_FORMS: Forms = ['строка', 'строки', 'строк'];

/** Число вида с единицей: у корзины — объекты, у остальных — строки («2 строки», «1 объект»). */
export const kindCount = (k: PurgeKind, n: number): string => countText(n, k === 'trash' ? OBJECT_FORMS : ROW_FORMS);

/** Поля условия формы. */
export interface PurgeForm {
  user: string;
  kinds: PurgeKind[];
  mode: 'before' | 'keep';
  /** Местная дата `YYYY-MM-DD` («старше даты»). */
  date: string;
  /** Поле N: текст или число (`bind:value` поля `type="number"` даёт число, пустое — `null`). */
  keep: string | number | null;
}

/** Местная дата `YYYY-MM-DD` → начало дня (RFC 3339, UTC), как фильтр «Аудита»; иначе `null`. */
export function dayStartIso(d: string): string | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(d);
  if (!m) return null;
  const t = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return Number.isNaN(t.getTime()) ? null : t.toISOString();
}

/** Ошибка формы (текстом) или `null`: вид не выбран, нет даты, N не целое 0…предел. */
export function formError(f: PurgeForm): string | null {
  if (!f.kinds.length) return 'Выберите, что очищать.';
  if (f.mode === 'before') return dayStartIso(f.date) ? null : 'Укажите дату: удалится то, что старше её начала.';
  const n = String(f.keep ?? '').trim();
  if (!/^\d+$/.test(n) || Number(n) > KEEP_LAST_MAX) return `N — целое от 0 до ${KEEP_LAST_MAX}.`;
  return null;
}

/** Запрос по форме без проверки ([`formError`] — раньше); виды — в порядке формы. */
export function requestOf(f: PurgeForm): PurgeRequest {
  const kinds = PURGE_KINDS.map((k) => k.kind).filter((k) => f.kinds.includes(k));
  const r: PurgeRequest = { user: f.user || null, kinds };
  if (f.mode === 'before') r.before = dayStartIso(f.date) ?? undefined;
  else r.keep_last = Number(String(f.keep ?? '').trim());
  return r;
}

/** Ключ запроса: предпросмотр годится, пока ключ формы тот же. */
export const requestKey = (r: PurgeRequest): string =>
  JSON.stringify([r.user, [...r.kinds].sort(), r.before ?? null, r.keep_last ?? null]);

/** Сумма чисел выбранных видов итога (с аудитом). */
export function totalOf(r: PurgeResult): number {
  return Object.values(r.totals).reduce<number>((s, n) => s + (n ?? 0), 0);
}

/** Виды итога для столбцов таблицы пользователей (аудит — отдельной строкой). */
export const userKinds = (r: PurgeResult): PurgeKind[] => r.kinds.filter((k) => k !== 'audit');

/** Строка условия для текста: «старше 01.11.2026» или «оставить 10 последних». */
export function condText(r: { before?: string | null; keep_last?: number | null }): string {
  if (r.before) {
    const d = new Date(r.before);
    return `старше ${d.toLocaleDateString('ru-RU')}`;
  }
  return `оставить ${r.keep_last ?? 0} последних`;
}
