// Экспорт заметки (M8.6, спецификация `docs/specs/2026-12-01-m8.6-doc-import-export.md` §1, §4):
// форматы окна `NoteExportDialog`, путь запроса, имя файла из `Content-Disposition` и тексты ошибок.
// Файл приходит через `fetch` клиента API и сохраняется из Blob **[решение исполнителя M8.6]**:
// запрос несёт cookie сессии и `X-Zam-User` администратора (ссылке браузера заголовок не передать),
// отказ (нет заметки, сбой построения PDF) показывается текстом в окне, а не страницей браузера;
// заметка — небольшой файл, держать его в памяти страницы до сохранения дёшево. Имя — из
// `Content-Disposition` сервера (RFC 6266: `filename*` в UTF-8 важнее `filename`).
// Модуль без runtime-импортов: его читает `node --test` (`web/test/noteExport.test.ts`).

export type ExportFormat = 'md' | 'pdf';

/** Форматы окна: подпись и пояснение. */
export const FORMATS: readonly { value: ExportFormat; label: string; hint: string }[] = [
  { value: 'md', label: 'Markdown (.md)', hint: 'текст заметки как сохранён — с frontmatter; вложения остаются ссылками' },
  { value: 'pdf', label: 'PDF', hint: 'для чтения и печати: заголовки, списки, таблицы, код и картинки заметки' },
];

/** Путь запроса от `api/v1`. */
export const exportPath = (node: string, f: ExportFormat): string => `notes/${encodeURIComponent(node)}/export?format=${f}`;

/** Имя файла без разделителей пути и запрещённых в Windows символов; управляющие — тоже `_`. */
const safe = (s: string): string => s.replace(/[\u0000-\u001f\u007f/\\:*?"<>|]+/g, '_').trim();

/** Имя по пути заметки: последний сегмент (без `.md`) и расширение формата. */
export function fallbackName(path: string, f: ExportFormat): string {
  const last = path.slice(path.lastIndexOf('/') + 1).replace(/\.md$/i, '');
  return `${safe(last) || 'заметка'}.${f}`;
}

/**
 * Имя файла из `Content-Disposition`: `filename*=UTF-8''…` (RFC 5987), иначе `filename="…"`;
 * разобрать не удалось или имени нет — `fallback`.
 */
export function fileNameOf(cd: string | null, fallback: string): string {
  if (!cd) return fallback;
  const star = /filename\*\s*=\s*([\w-]*)'[^']*'([^;]+)/i.exec(cd);
  if (star) {
    try {
      const n = safe(decodeURIComponent(star[2].trim().replace(/^"|"$/g, '')));
      if (n) return n;
    } catch {
      /* испорченная %-последовательность — к `filename` */
    }
  }
  const plain = /(?:^|;)\s*filename\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^;]*))/i.exec(cd);
  const n = safe((plain?.[1] ?? plain?.[2] ?? '').replace(/\\(.)/g, '$1'));
  return n || fallback;
}

/** Отказ экспорта по коду ответа (`status` 0 — нет ответа). */
export function exportFailText(status: number, detail: string): string {
  switch (status) {
    case 0:
      return detail || 'нет связи с сервером';
    case 403:
      return 'нет права чтения этой заметки';
    case 404:
      return 'заметка не найдена: возможно, она удалена или перемещена';
    case 400:
    case 415:
    case 501:
      return 'сервер не умеет экспорт в этот формат — обновите сервер';
    case 429:
    case 503:
      return 'сервер занят — повторите позже';
  }
  if (status >= 500) return detail ? `файл не построен: ${detail}` : 'файл не построен — ошибка сервера';
  return detail || `ошибка сервера (${status})`;
}
