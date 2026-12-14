// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Импорт документов в заметки (M8.6, спецификация §1, §2, §4): разбор ответов preview и commit,
// строки списка и их состояния, добавление файлов (повторы, предел 50), проверка заголовков, сбор
// тел commit по токенам, итог commit, тексты видов, причин отказа, предупреждений и ошибок HTTP.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  EXPIRED_TEXT,
  MAX_FILES,
  addNotice,
  analysisText,
  applyCommit,
  applyPreview,
  baseTitle,
  commitFailText,
  commitGroups,
  destText,
  extOf,
  failGroup,
  failItem,
  fileId,
  kindLabel,
  newItem,
  parseCommit,
  parsePreview,
  pickFiles,
  previewFailText,
  progressText,
  readyItems,
  reasonText,
  requeue,
  resultText,
  staleItems,
  titleErrors,
  totalText,
  warningText,
  type Item,
  type PreviewFile,
} from '../src/lib/docImport.ts';

const pf = (o: Partial<PreviewFile> = {}): PreviewFile => ({
  i: 0,
  name: 'Отчёт.docx',
  size: 2048,
  kind: 'docx',
  ok: true,
  reason: '',
  title: 'Годовой отчёт',
  title_source: 'document',
  chars: 12345,
  preview: '# Годовой отчёт\n\nТекст',
  warnings: [],
  ...o,
});

/** Строка `ready` с токеном. */
function ready(key: number, title: string, token = `t${key}`, i = 0): Item {
  const it = newItem(key, { name: `${title}.pdf`, size: 10 });
  applyPreview(it, pf({ i, title, name: `${title}.pdf` }), token);
  return it;
}

test('doc_import_parse_preview', () => {
  const r = parsePreview({
    token: 'tok1',
    expires_at: '2026-12-01T10:30:00Z',
    extra: 1,
    files: [
      { i: 0, name: 'a.docx', size: 10, kind: 'docx', ok: true, title: 'A', title_source: 'document', chars: 5, preview: '# A', warnings: ['w', 3, ''], unknown: true },
      { i: 1, name: 'b.png', size: 20, kind: 'image', ok: false, reason: 'image' },
      { name: 'без номера' },
    ],
  });
  assert.equal(r.token, 'tok1');
  assert.equal(r.expires_at, '2026-12-01T10:30:00Z');
  // запись без `i` пропущена, неизвестные поля и не-строки предупреждений — тоже
  assert.equal(r.files.length, 2);
  assert.deepEqual(r.files[0].warnings, ['w']);
  assert.equal(r.files[0].title_source, 'document');
  // нет полей — значения по умолчанию
  assert.deepEqual(r.files[1], {
    i: 1,
    name: 'b.png',
    size: 20,
    kind: 'image',
    ok: false,
    reason: 'image',
    title: '',
    title_source: 'filename',
    chars: 0,
    preview: '',
    warnings: [],
    recognize: false,
  });
  assert.throws(() => parsePreview({ files: [] }), /не по контракту/);
  assert.throws(() => parsePreview(null), /не по контракту/);
  assert.throws(() => parsePreview({ token: 't' }), /не по контракту/);
});

test('doc_import_parse_commit', () => {
  const r = parseCommit({
    created: [{ i: 0, id: '01N', path: 'Проекты/Отчёт' }, { id: 'без i' }],
    errors: [{ i: 1, reason: 'заметка с таким именем уже есть — измените заголовок' }],
  });
  assert.deepEqual(r.created, [{ i: 0, id: '01N', path: 'Проекты/Отчёт' }]);
  assert.deepEqual(r.errors, [{ i: 1, reason: 'заметка с таким именем уже есть — измените заголовок' }]);
  assert.deepEqual(parseCommit({}), { created: [], errors: [] });
});

test('doc_import_item_states', () => {
  const it = newItem(1, { name: 'План.PDF', size: 1000 });
  assert.equal(it.state, 'wait');
  assert.equal(it.kind, 'pdf');
  assert.equal(progressText(it), 'в очереди');
  it.state = 'send';
  it.sent = 450;
  assert.equal(progressText(it), 'отправка 45 %');
  it.sent = 1000;
  assert.equal(progressText(it), 'анализ…');

  // итог: заголовок из документа, предупреждения текстом
  applyPreview(it, pf({ title: '  План работ ', warnings: ['formatting_lost', 'таблица обрезана до 1000 строк'] }), 'tokA');
  assert.equal(it.state, 'ready');
  assert.equal(it.title, 'План работ');
  assert.equal(it.fromDoc, true);
  assert.equal(it.token, 'tokA');
  assert.deepEqual(it.warnings, ['форматирование не сохраняется', 'таблица обрезана до 1000 строк']);
  assert.equal(it.chars, 12345);

  // заголовка нет — из имени файла; источник «из имени файла»
  const b = newItem(2, { name: 'заметки.txt', size: 5 });
  applyPreview(b, pf({ name: 'заметки.txt', title: '', title_source: 'filename' }), 'tokB');
  assert.equal(b.title, 'заметки');
  assert.equal(b.fromDoc, false);

  // правленый заголовок повторный анализ не меняет
  it.title = 'Мой заголовок';
  it.edited = true;
  requeue(it);
  assert.equal(it.state, 'wait');
  assert.equal(it.token, null);
  applyPreview(it, pf({ title: 'Другой' }), 'tokC');
  assert.equal(it.title, 'Мой заголовок');
  assert.equal(it.token, 'tokC');

  // отказ — причина текстом, токена нет
  const c = newItem(3, { name: 'фото.jpg', size: 5 });
  applyPreview(c, pf({ ok: false, kind: 'image', reason: 'image', title: '' }), 'tokD');
  assert.equal(c.state, 'refused');
  assert.equal(c.token, null);
  assert.match(c.reason, /OCR/);

  // сбой анализа
  failItem(b, 'сервер занят — повторите позже', true);
  assert.equal(b.state, 'failed');
  assert.equal(b.retry, true);
  assert.equal(b.token, null);
});

test('doc_import_pick_files', () => {
  const a = { name: 'a.pdf', size: 1, lastModified: 1 };
  const b = { name: 'b.pdf', size: 2, lastModified: 1 };
  // повтор того же файла (и внутри одного добавления) — не добавляется
  assert.deepEqual(pickFiles([fileId(a)], [a, b, b]), { take: [1], dup: 2, over: 0 });
  // предел окна
  const many = Array.from({ length: MAX_FILES + 3 }, (_, n) => ({ name: `f${n}.md`, size: n }));
  const r = pickFiles([], many);
  assert.equal(r.take.length, MAX_FILES);
  assert.equal(r.over, 3);
  assert.deepEqual(pickFiles(['x'], [a, b], 2), { take: [0], dup: 0, over: 1 });
  // пояснение
  assert.equal(addNotice({ dup: 0, over: 0 }), '');
  assert.equal(addNotice({ dup: 1, over: 0 }), '1 файл уже в списке.');
  assert.equal(addNotice({ dup: 2, over: 3 }), 'Не добавлено 3 файла: за раз — не больше 50; 2 файла уже в списке.');
  assert.equal(addNotice({ dup: 0, over: 0 }, 2), '2 папки пропущены — выберите файлы внутри.');
});

test('doc_import_title_errors', () => {
  const a = ready(1, 'Отчёт');
  const b = ready(2, ' Отчёт  ');
  const c = ready(3, 'План');
  const d = ready(4, 'Пусто');
  d.title = '   ';
  const refused = newItem(5, { name: 'x.png', size: 1 });
  applyPreview(refused, pf({ ok: false, reason: 'image' }), 't5');
  refused.title = 'Отчёт';
  const e = titleErrors([a, b, c, d, refused]);
  // одинаковые заголовки (без краёв и лишних пробелов) — у обоих; пустой — свой текст; отказ не
  // считается
  assert.deepEqual([...e.keys()].sort(), [1, 2, 4]);
  assert.match(e.get(1)!, /у другого файла/);
  assert.match(e.get(4)!, /Укажите заголовок/);
  assert.equal(titleErrors([a, c]).size, 0);
  // строки к импорту
  assert.deepEqual(readyItems([a, refused, c]).map((x) => x.key), [1, 3]);
});

test('doc_import_commit_groups', () => {
  const a = ready(1, 'А', 'tok1', 0);
  const b = ready(2, '  Б  в ', 'tok1', 1);
  b.recognize = true;
  const c = ready(3, 'В', 'tok2', 0);
  const stale = ready(4, 'Г', 'tok3', 0);
  stale.token = null;
  const w = newItem(5, { name: 'ждёт.md', size: 1 });
  const g = commitGroups([a, b, c, stale, w], 'Проекты/Отчёты', true);
  assert.deepEqual(g, [
    { keys: [1, 2], body: { token: 'tok1', folder: 'Проекты/Отчёты', attach_original: true, items: [{ i: 0, title: 'А' }, { i: 1, title: 'Б в', recognize: true }] } },
    { keys: [3], body: { token: 'tok2', folder: 'Проекты/Отчёты', attach_original: true, items: [{ i: 0, title: 'В' }] } },
  ]);
  // израсходованный токен — повторный анализ перед commit
  assert.deepEqual(staleItems([a, stale, w]).map((x) => x.key), [4]);
  assert.equal(commitGroups([a], '', false)[0].body.attach_original, false);
});

test('doc_import_apply_commit', () => {
  const a = ready(1, 'А', 'tok1', 0);
  const b = ready(2, 'Б', 'tok1', 1);
  const c = ready(3, 'В', 'tok1', 2);
  const other = ready(4, 'Г', 'tok2', 0);
  const items = [a, b, c, other];
  const made = applyCommit(items, [1, 2, 3], {
    created: [{ i: 0, id: '01A', path: 'А' }],
    errors: [{ i: 1, reason: 'name_taken' }],
  });
  assert.deepEqual(made, [{ key: 1, id: '01A', path: 'А', title: 'А' }]);
  // ошибка — у строки; не упомянутая сервером — своим текстом; токен группы израсходован
  assert.equal(b.error, 'заметка с таким именем уже есть — измените заголовок');
  assert.match(c.error, /не сообщил итог/);
  assert.deepEqual([a.token, b.token, c.token], [null, null, null]);
  // строки другой группы не тронуты
  assert.equal(other.token, 'tok2');
  assert.equal(other.error, '');
  failGroup(items, [4], 'сервер занят — импортируйте ещё раз позже');
  assert.equal(other.error, 'сервер занят — импортируйте ещё раз позже');
  assert.equal(other.token, null);
});

test('doc_import_kind_labels', () => {
  assert.equal(kindLabel('pdf', 'x.pdf'), 'PDF');
  assert.equal(kindLabel('docx', 'x.docx'), 'Word');
  assert.equal(kindLabel('DOC', 'x.doc'), 'Word 97–2003');
  assert.equal(kindLabel('', 'книга.epub'), 'Электронная книга');
  assert.equal(kindLabel('', 'таблица.xlsm'), 'Таблица Excel');
  assert.equal(kindLabel('', 'архив.7z'), '7Z');
  assert.equal(kindLabel('', 'Makefile'), 'Без расширения');
  // незнакомый вид сервера — как пришёл
  assert.equal(kindLabel('djvu', 'x.djvu'), 'djvu');
  // отказ до разбора (размер, пакет): сервер шлёт unknown — вид по расширению
  assert.equal(kindLabel('unknown', 'отчёт.docx'), 'Word');
  assert.equal(kindLabel('unknown', 'x.bin'), 'Не распознан');
  assert.equal(kindLabel('code', 'main.rs'), 'Код или настройки');
  assert.equal(extOf('a.b.TXT'), 'txt');
  assert.equal(extOf('.bashrc'), '');
  assert.equal(baseTitle('Годовой отчёт.final.docx'), 'Годовой отчёт.final');
  assert.equal(baseTitle('.env'), '.env');
});

test('doc_import_texts', () => {
  // причины: код — текстом, текст сервера — как есть, пусто — «причина не указана»
  assert.match(reasonText('archive'), /Импорт архива \(\.zip\)/);
  assert.match(reasonText('encrypted'), /паролем/);
  assert.equal(reasonText('PDF без текстового слоя (скан) — нужно распознавание текста'), 'PDF без текстового слоя (скан) — нужно распознавание текста');
  assert.equal(reasonText('  '), 'причина не указана');
  assert.equal(warningText('table_truncated'), 'таблица обрезана по пределу строк и столбцов');
  assert.equal(warningText('своё предупреждение'), 'своё предупреждение');

  // отказ анализа по коду ответа
  assert.deepEqual(previewFailText(413, ''), { text: 'файл больше предела размера сервера (limits.blob_max_bytes)', retry: false });
  assert.deepEqual(previewFailText(403, 'forbidden'), { text: 'нет права записи в это пространство', retry: false });
  assert.equal(previewFailText(503, '').retry, true);
  assert.equal(previewFailText(0, '').retry, true);
  assert.match(previewFailText(0, '').text, /нет связи/);
  assert.deepEqual(previewFailText(422, 'empty'), { text: 'пустой документ: текста нет', retry: false });
  assert.deepEqual(previewFailText(500, ''), { text: 'ошибка сервера (500)', retry: true });
  // отказ CSRF (вход сменился в другой вкладке, повтор отправки не помог, M8.10 §17.6б п. 3) — не
  // «нет права записи»: текст сервера и повтор
  const stale = 'Страница устарела: вход в этом браузере сменился — обновите страницу';
  assert.deepEqual(previewFailText(403, stale, '/problems/csrf'), { text: stale, retry: true });
  assert.deepEqual(previewFailText(403, 'доступ запрещён', 'about:blank'), {
    text: 'нет права записи в это пространство',
    retry: false,
  });

  // отказ commit
  assert.equal(commitFailText(404, ''), EXPIRED_TEXT);
  assert.equal(EXPIRED_TEXT, 'анализ устарел — добавьте файлы снова');
  assert.equal(commitFailText(403, ''), 'нет права записи в это пространство');
  assert.equal(commitFailText(403, stale, '/problems/csrf'), stale);
  assert.equal(commitFailText(409, 'conflict'), 'заметка с таким именем уже есть — измените заголовок');
  assert.equal(commitFailText(500, ''), 'ошибка сервера (500)');

  // итог, место, объём, ход анализа
  assert.equal(resultText(3, 0), 'Создано: 3 заметки.');
  assert.equal(resultText(1, 2), 'Создано: 1 заметка; не удалось: 2 файла — причины у файлов в списке.');
  assert.equal(resultText(0, 5), 'Заметки не созданы; не удалось: 5 файлов — причины у файлов в списке.');
  assert.equal(destText('Knowledge', ''), 'Knowledge: /');
  assert.equal(destText('Knowledge', 'Проекты/Отчёты'), 'Knowledge: /Проекты/Отчёты');
  assert.equal(totalText([{ name: 'a', size: 1024 }, { name: 'b', size: 1536 }]), '2 файла · 2,5 КБ');
  const items = [ready(1, 'А'), newItem(2, { name: 'b.md', size: 1 }), newItem(3, { name: 'c.md', size: 1 })];
  items[2].state = 'send';
  assert.equal(analysisText(items), 'Анализ: 1 из 3 файлов');
  assert.equal(analysisText([ready(1, 'А')]), '');
  assert.equal(analysisText([newItem(9, { name: 'a.md', size: 1 })]), 'Анализ: 0 из 1 файла');
});
