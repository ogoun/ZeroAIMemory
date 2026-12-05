// Отметка пункта «Обновление» в меню администрирования (M8.9 §7): доступна новая версия сервера.
// Одно состояние на страницу (как точки шапки, `attention.svelte.ts`): оболочка администратора
// один раз при загрузке спрашивает `GET /admin/update` (`refreshUpdate`), страница «Обновление»
// обновляет его своими свежими ответами (`noteUpdate`: проверка, ход и итог обновления). Опроса
// по таймеру нет. Отказ запроса (403 у не-администратора, сеть) — молча, без отметки: это
// подсказка, а не страница.
import { getUpdate, type UpdateView } from './api';

/** Доступная новая версия (`available.version`); `null` — нет или ещё не известно. */
export const updateMark = $state<{ available: string | null }>({ available: null });

/** Свежий ответ `GET`/`POST /admin/update…` — в отметку. */
export function noteUpdate(v: Pick<UpdateView, 'available'>): void {
  updateMark.available = v.available?.version ?? null;
}

/** Перечитать (оболочка администратора, один раз при загрузке). */
export async function refreshUpdate(): Promise<void> {
  try {
    noteUpdate(await getUpdate());
  } catch {
    /* без отметки */
  }
}
