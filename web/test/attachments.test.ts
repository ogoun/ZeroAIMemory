// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Причины пропуска «Разобрать снова» по-русски (M8.10 §5.3): один словарь у списка вложений и
// у страницы «Индекс» (рецензия T10, Minor 4).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { skipText, stateText } from '../src/lib/attachments.ts';

test('skipText: пропуски сервера, коды неудачи, неизвестное — как есть', () => {
  assert.equal(skipText('not_found'), 'вложение не найдено');
  assert.equal(skipText('too_large'), 'файл больше предела разбора — повтор не поможет');
  assert.equal(skipText('blob_missing'), 'файла всё ещё нет в хранилище');
  assert.equal(skipText('done'), 'текст уже извлечён полностью');
  assert.equal(skipText('pending'), 'уже в очереди на разбор');
  // иной код неудачи (`pdfium_unavailable`, `index_failed`) — текстом причины неудачи
  assert.equal(skipText('pdfium_unavailable'), 'на сервере нет библиотеки PDF (pdfium)');
  assert.equal(skipText('index_failed'), 'ошибка индексации');
  assert.equal(skipText('новый_код'), 'новый_код');
});

test('stateText: причина too_large — та же фраза, что в пропуске повтора', () => {
  const s = stateText({ extract_state: 'failed', extract_error: 'too_large', ocr_needed: false });
  assert.equal(s, 'текст не извлечён: файл больше предела разбора');
  assert.ok(skipText('too_large').startsWith('файл больше предела разбора'));
});

test('stateText: постраничный OCR и совместимость со старым сервером', () => {
  const base = { extract_state: 'done' as const, extract_error: null, ocr_needed: false };
  assert.equal(
    stateText({ ...base, ocr_needed: true }),
    'текст извлечён · нужно распознавание',
  );
  assert.equal(
    stateText({ ...base, ocr_state: 'running', ocr_pages: { total: 40, done: 11, empty: 1, failed: 0 } }),
    'распознаётся: 12 из 40 стр.',
  );
  assert.equal(
    stateText({ ...base, ocr_state: 'done', ocr_pages: { total: 40, done: 40, empty: 0, failed: 0 } }),
    'распознано (OCR): 40 стр.',
  );
  assert.equal(
    stateText({ ...base, ocr_state: 'partial', ocr_pages: { total: 40, done: 37, empty: 1, failed: 2 } }),
    'распознано частично: 38 из 40, ошибок — 2',
  );
  assert.equal(stateText({ ...base, ocr_state: 'unavailable', ocr_error: 'ocr_disabled' }), 'распознавание выключено');
});
