// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Экспорт заметки (M8.6, спецификация §1, §4): путь запроса, имя файла из `Content-Disposition`
// (RFC 6266, `filename*` RFC 5987), запасное имя по пути заметки, тексты отказов.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { FORMATS, exportFailText, exportPath, fallbackName, fileNameOf } from '../src/lib/noteExport.ts';

test('note_export_path_and_formats', () => {
  assert.equal(exportPath('01ABC', 'md'), 'notes/01ABC/export?format=md');
  assert.equal(exportPath('a/b', 'pdf'), 'notes/a%2Fb/export?format=pdf');
  assert.deepEqual(FORMATS.map((f) => f.label), ['Markdown (.md)', 'PDF']);
});

test('note_export_file_name', () => {
  const fb = 'запас.md';
  // `filename*` в UTF-8 важнее `filename`
  assert.equal(
    fileNameOf(`attachment; filename="Otchet.pdf"; filename*=UTF-8''%D0%9E%D1%82%D1%87%D1%91%D1%82%202026.pdf`, fb),
    'Отчёт 2026.pdf',
  );
  assert.equal(fileNameOf(`attachment; filename*=utf-8'ru'%D0%9F%D0%BB%D0%B0%D0%BD.md`, fb), 'План.md');
  // только `filename` — в кавычках с экранированием и без кавычек
  assert.equal(fileNameOf('attachment; filename="a \\"b\\".md"', fb), 'a _b_.md');
  assert.equal(fileNameOf('attachment; filename=note.md', fb), 'note.md');
  // разделители пути и запрещённые символы — `_`
  assert.equal(fileNameOf(`attachment; filename*=UTF-8''..%2F..%2Fetc%2Fpasswd`, fb), '.._.._etc_passwd');
  // испорченная %-последовательность — к `filename`, нет имени — запасное
  assert.equal(fileNameOf(`attachment; filename*=UTF-8''%E0%A4%A; filename="x.md"`, fb), 'x.md');
  assert.equal(fileNameOf('attachment', fb), fb);
  assert.equal(fileNameOf(null, fb), fb);
  assert.equal(fileNameOf('attachment; filename=""', fb), fb);
});

test('note_export_fallback_name', () => {
  assert.equal(fallbackName('Проекты/Установка', 'pdf'), 'Установка.pdf');
  assert.equal(fallbackName('Проекты/Установка.md', 'md'), 'Установка.md');
  assert.equal(fallbackName('a:b', 'md'), 'a_b.md');
  assert.equal(fallbackName('', 'pdf'), 'заметка.pdf');
});

test('note_export_fail_text', () => {
  assert.equal(exportFailText(0, ''), 'нет связи с сервером');
  assert.equal(exportFailText(403, ''), 'нет права чтения этой заметки');
  assert.match(exportFailText(404, ''), /не найдена/);
  assert.match(exportFailText(400, ''), /не умеет экспорт/);
  assert.equal(exportFailText(503, ''), 'сервер занят — повторите позже');
  assert.equal(exportFailText(500, 'шрифт не найден'), 'файл не построен: шрифт не найден');
  assert.equal(exportFailText(500, ''), 'файл не построен — ошибка сервера');
  assert.equal(exportFailText(422, 'слишком большая заметка'), 'слишком большая заметка');
});
