/** Целей у ручной пробы — не больше (сервер: `MANUAL_TARGETS_MAX`, как у пробы из кэша). */
export const PROBE_TARGETS_MAX = 5;

/** Ссылка на запись формы `<буква>:<id>` (id — 26 знаков ULID: `i:01KQ…`, `n:01KQ…`). */
const REF_FORM = /^[a-z]:[0-9A-Za-z]{26}$/;

/**
 * Цели ручной пробы из поля: ссылки через пробел, запятую, точку с запятой или с новой строки,
 * повторы — один раз. Не ссылка `<буква>:<id>`, ни одной или больше пяти — `error` с текстом для
 * поля.
 */
export function parseProbeTargets(text: string): { refs: string[] } | { error: string } {
  const refs = [...new Set(text.split(/[\s,;]+/).filter(Boolean))];
  const bad = refs.filter((r) => !REF_FORM.test(r));
  if (bad.length) {
    const what = bad.length > 1 ? 'не ссылки' : 'не ссылка';
    return { error: `${bad.map((b) => `«${b}»`).join(', ')} — ${what} вида <буква>:<id> (i:01KQ… — insight, n:01KQ… — заметка, k:01KQ… — задача).` };
  }
  if (!refs.length) return { error: 'Нужна хотя бы одна цель — запись, которую вопрос должен находить.' };
  if (refs.length > PROBE_TARGETS_MAX) return { error: `Целей — не больше ${PROBE_TARGETS_MAX}: оставьте главные записи.` };
  return { refs };
}
