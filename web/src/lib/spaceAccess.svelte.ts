// Права в пространствах на странице (M7.7, спецификация §13.6): одно место, где WebUI знает доступ
// сессии к каждому пространству — своё, администратор, участник `rw`, участник `ro` (`spaceAccess.ts`).
// Реестр — реактивная `SvelteMap` «пользователь → ответ `GET /spaces`»: его наполняют те, кто и так
// читает пространства, — оболочка (журналы), дерево, страница заметки; каждый свежий ответ заменяет
// прежний (права меняются без перезагрузки страницы со следующим чтением). Страницы спрашивают
// `canWrite(user, space)` (ссылка пространства — как в адресе) в разметке и прячут действия записи;
// пока реестр пуст — `false`: оболочка и дерево показывают журналы и заметки после него. Новый вход
// (`Shell` смонтирован) — реестр с чистого листа: права прежней сессии не переходят к новой.
import { SvelteMap } from 'svelte/reactivity';
import { spaceMatches, type Space } from './api';
import { spaceRight, writable, type SpaceRight } from './spaceAccess';

/** Ответ `GET /spaces` пользователя: режим сессии и пространства. */
interface Known {
  access: string;
  spaces: Space[];
}

const known = new SvelteMap<string, Known>();

/** Реестр пространств пользователей страницы. */
export const spaceRights = {
  /** Свежий ответ `GET /spaces` пользователя `user` (как его отдал `listSpaces`). */
  remember(user: string, r: { access: string; spaces: Space[] }): void {
    known.set(user, { access: r.access, spaces: r.spaces });
  },
  /** Новая сессия: прежние права не действуют. */
  clear(): void {
    known.clear();
  },
};

/** Пространство `space` пользователя `user` из реестра; не загружено или недоступно — `null`. */
export function spaceIn(user: string, space: string): Space | null {
  return known.get(user)?.spaces.find((s) => spaceMatches(s, space)) ?? null;
}

/** Право сессии в пространстве `space` пользователя `user`; не известно — `null`. */
export function rightIn(user: string, space: string): SpaceRight | null {
  const k = known.get(user);
  return k ? spaceRight(spaceIn(user, space), k.access) : null;
}

/** Действия записи в пространстве показываются: право известно и оно не `ro`. */
export const canWrite = (user: string, space: string): boolean => writable(rightIn(user, space));
