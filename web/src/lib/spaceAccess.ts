// Право сессии WebUI в пространстве (M7.7, спецификация §13.6, решение владельца 2026-11-29
// «Скрывай, максимум удобства должно быть»): участнику `ro` общего решения WebUI не показывает
// действий записи. Источник — реестр пространств пользователя (`GET /spaces`, как у дерева и «Моих
// решений»): у пространства — `role` (`personal` | `owner` | `member`) и режим участника `access`
// (`rw` | `ro`), у ответа — `access` сессии (`admin` у администратора: ему можно всё и в пространствах
// чужих решений пользователя). Сервер прав не меняет: запись участника `ro` — 403 с прежним текстом
// (гонка — права сняли, пока страница открыта). Реактивный реестр страниц — `spaceAccess.svelte.ts`;
// этот модуль без DOM и без runtime-импортов: его читает `node --test` (`web/test/spaceAccess.test.ts`).

/** Право в пространстве: своё (личное или своё решение), администратор, участник `rw` или `ro`. */
export type SpaceRight = 'owner' | 'admin' | 'rw' | 'ro';

/** Пространство из реестра (`GET /spaces`): отношение пользователя и режим участника. */
export interface SpaceAccessSource {
  role?: string | null;
  access?: string | null;
  team_role?: string | null;
}

/**
 * Право сессии в пространстве `space`; `session` — поле `access` ответа `GET /spaces` (`admin` |
 * `rw` | `ro`). Пространства нет (не загружено, недоступно) — `null`. Режим участника не `rw`
 * (в том числе неизвестный) — `ro`: запись закрыта, пока сервер не сказал иного.
 */
export function spaceRight(space: SpaceAccessSource | null | undefined, session: string | null | undefined): SpaceRight | null {
  if (!space) return null;
  if (session === 'admin') return 'admin';
  if (session === 'ro') return 'ro';
  if (space.role === 'member') return space.access === 'rw' ? 'rw' : 'ro';
  if (space.role === 'team') return space.team_role === 'moderate' ? 'rw' : 'ro';
  return 'owner';
}

/** Можно писать: право известно и оно не `ro`. Неизвестное — нет (кнопки появятся с реестром). */
export const writable = (r: SpaceRight | null): boolean => r !== null && r !== 'ro';

/** Строка страницы заметки участника `ro` (и подсказки метки «только чтение»). */
export const READ_ONLY_LINE = 'Только чтение: доступ выдан владельцем решения';

/** Подсказка метки «только чтение»: у кого просить запись — словами кнопки владельца «Разрешить
 * запись» в «Моих решениях» (M7.7, задача 6б, решение 207). */
export function readOnlyHint(owner: string | null | undefined): string {
  const who = owner?.trim();
  return `${READ_ONLY_LINE}${who ? ` (${who})` : ''}. Чтобы писать, попросите владельца разрешить запись.`;
}
