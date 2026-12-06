// Кем снята копия сервера в WebUI (M8.10 §11 M7): подписи страницы «Администрирование → Копии» —
// колонка «Кем», строка карточки «кем: …», «идёт с ЧЧ:ММ (…)» и «Готово в ЧЧ:ММ (…)». Отдельно от
// `backups.ts`: тот попадает в стартовый чанк через плашку `BackupBanner`, а эти подписи нужны
// только ленивой странице «Копии» (бюджет `size-limit` стартового чанка).
// Модуль без runtime-импортов: его читает `node --test` (`web/test/backups.test.ts`,
// `web/test/update.test.ts`).
import type { CopyBy } from './api';

/**
 * Кем снята готовая копия (поле `by` описи) — колонка «Кем» и строка карточки «Готовых копий»
 * (M8.10 §11 M7): «WebUI», «по расписанию», «перед обновлением», «из консоли»; поля нет (копия
 * до 0.0.35-m8.10) или значение не известно этой версии WebUI — «—».
 */
export function madeByText(by?: string | null): string {
  switch (by) {
    case 'webui':
      return 'WebUI';
    case 'schedule':
      return 'по расписанию';
    case 'update':
      return 'перед обновлением';
    case 'console':
      return 'из консоли';
    default:
      return '—';
  }
}

/** Кто снимает копию — для «идёт с ЧЧ:ММ (…)» и «Готово в ЧЧ:ММ (…)»; копия перед обновлением
 * сервера — M8.9 §5.3 п. 2; страница «Копии» (и `by` не пришёл) — «из WebUI». */
export const byText = (by: CopyBy | undefined): string => (!by || by === 'webui' ? 'из WebUI' : madeByText(by));
