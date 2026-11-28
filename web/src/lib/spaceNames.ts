// Пространство по-человечески (M7.7, решение координатора 184): везде, где WebUI показывает запись
// памяти или работу над пространством, рядом видно, к какому проекту она относится, — имя решения,
// «Knowledge», «Rules» или «Human», а не id. Общий помощник страниц «Внутренние работы»,
// «Предложения», «Проверка памяти»: имя — из реестра пространств пользователя (`GET /spaces`, как у
// дерева и «Моих решений»; загрузка с кэшем — `spaceLabels` в `worksApi.ts`) или из ответа сервера
// (`space_name` у работы и её элементов). Модуль без DOM и без runtime-импортов: его читает
// `node --test` (`web/test/spaceNames.test.ts`).

/** Пространство из реестра или ответа сервера: вид и имя (у решения — его имя). */
export interface SpaceNameSource {
  id?: string;
  kind?: string | null;
  name?: string | null;
}

/** Имена фиксированных пространств — как в дереве. */
const FIXED: Record<string, string> = { knowledge: 'Knowledge', rules: 'Rules', human: 'Human' };

/** Имя пространства для человека: решение — его имя (пустое — «решение без имени»), фиксированное —
 * «Knowledge», «Rules», «Human»; вид неизвестен — имя как есть; ничего нет — ''. */
export function spaceLabel(s: SpaceNameSource | null | undefined): string {
  if (!s) return '';
  const name = s.name?.trim() ?? '';
  if (s.kind && FIXED[s.kind]) return FIXED[s.kind];
  if (s.kind === 'solution') return name || 'решение без имени';
  return name;
}

/** Справочник «id пространства → имя для человека» из реестра пространств пользователя. */
export function spaceLabelMap(spaces: readonly SpaceNameSource[]): Map<string, string> {
  const m = new Map<string, string>();
  for (const s of spaces) if (s.id) m.set(s.id, spaceLabel(s));
  return m;
}

/** Имя пространства `id` по справочнику; нет в нём (чужое, удалённое) — '' (ссылку показывает
 * вызывающий — вторичной). */
export const spaceLabelOf = (m: ReadonlyMap<string, string>, id: string | null | undefined): string =>
  (id && m.get(id)) || '';
