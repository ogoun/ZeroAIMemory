// Импорт документов в заметки и экспорт заметки из WebUI (M8.6, спецификация
// `docs/specs/2026-12-01-m8.6-doc-import-export.md` §1, §6): «Импорт…» у папки над «Удалить»,
// окно — выбор и перетаскивание файлов, анализ на сервере (заголовок из документа или имени файла,
// начало Markdown, отказ с причиной), правка заголовка, «Импорт (N)», ссылки на созданные заметки,
// дерево обновляется; «Экспорт…» у заметки — Markdown и PDF скачиваются с именем по заголовку.
// Сервер — настоящий (release, global-setup), файлы собираются в тесте.
import { readFileSync } from 'node:fs';
import { expect, test, type Page } from '@playwright/test';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');

test.use({ storageState: ADMIN_STATE });

/** Ошибки JS, CSP и неожиданные HTTP-ответы страницы. */
function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected =
      (r.status() === 401 && path.endsWith('/api/v1/auth/me')) ||
      (r.status() === 404 && path.endsWith('/favicon.ico'));
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

const tree = (page: Page) => page.locator('nav[aria-label="Дерево заметок"]');

/** Папка в Knowledge администратора — REST сессией (CSRF из `/auth/me`). */
async function makeFolder(page: Page, path: string): Promise<void> {
  const me = await page.request.get(`${base()}api/v1/auth/me`);
  expect(me.ok()).toBe(true);
  const { csrf } = (await me.json()) as { csrf: string };
  const r = await page.request.post(`${base()}api/v1/nodes`, {
    headers: { 'X-CSRF-Token': csrf },
    data: { space: 'knowledge', path, kind: 'folder' },
  });
  expect(r.ok(), await r.text()).toBe(true);
}

const MD = `---
title: Протокол встречи
---

# Протокол встречи

Решили перенести выпуск на неделю. Ответственный — Иван.
`;
const HTML = `<!doctype html><html><head><title>Справка по сборке</title></head><body>
<h1>Справка по сборке</h1><p>Сборка: <strong>cargo build --release</strong>.</p>
<ul><li>Windows</li><li>Linux</li></ul></body></html>`;
// PNG 1×1 — изображение: отказ «распознавание текста пока не поддерживается»
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
);

test('doc_import_dialog_then_export', async ({ page }) => {
  test.setTimeout(180_000);
  const problems = watch(page);
  const run = Date.now().toString(36);
  const folder = `Импорт ${run}`;
  await makeFolder(page, folder);

  await page.goto(base());
  const t = tree(page);
  const kn = t.getByRole('button', { name: 'Knowledge', exact: true }).first();
  await expect(kn).toBeVisible();
  if ((await kn.getAttribute('aria-expanded')) !== 'true') await kn.click();
  const folderBtn = t.getByRole('button', { name: folder, exact: true });
  await expect(folderBtn).toBeVisible();

  // меню папки: «Импорт…» стоит над «Удалить»
  await t.getByRole('button', { name: `Действия: ${folder}` }).click();
  const items = page.getByRole('menu').getByRole('menuitem');
  const labels = await items.allTextContents();
  expect(labels.indexOf('Импорт…')).toBeGreaterThanOrEqual(0);
  expect(labels.indexOf('Импорт…')).toBe(labels.indexOf('Удалить') - 1);
  await page.getByRole('menuitem', { name: 'Импорт…' }).click();

  const dlg = page.getByRole('dialog', { name: 'Импорт документов' });
  await expect(dlg).toContainText(`/${folder}`);
  await dlg.locator('input[type="file"]').setInputFiles([
    { name: 'protocol.md', mimeType: 'text/markdown', buffer: Buffer.from(MD) },
    { name: 'notes-2026.txt', mimeType: 'text/plain', buffer: Buffer.from('Первая строка.\n\nВторая строка.\n') },
    { name: 'photo.png', mimeType: 'image/png', buffer: PNG },
  ]);

  // перетаскивание: файл, брошенный в окно, встаёт в тот же список
  const dt = await page.evaluateHandle((html) => {
    const d = new DataTransfer();
    d.items.add(new File([html], 'build.html', { type: 'text/html' }));
    return d;
  }, HTML);
  await dlg.getByTestId('doc-drop').dispatchEvent('dragenter', { dataTransfer: dt });
  await dlg.getByTestId('doc-drop').dispatchEvent('dragover', { dataTransfer: dt });
  await dlg.getByTestId('doc-drop').dispatchEvent('drop', { dataTransfer: dt });

  const list = dlg.getByRole('list', { name: 'Файлы для импорта' });
  const row = (name: string) => list.getByRole('listitem').filter({ hasText: name });
  await expect(row('protocol.md')).toContainText('можно импортировать', { timeout: 30_000 });
  await expect(row('notes-2026.txt')).toContainText('можно импортировать', { timeout: 30_000 });
  await expect(row('build.html')).toContainText('можно импортировать', { timeout: 30_000 });
  await expect(row('photo.png')).toContainText('нельзя импортировать', { timeout: 30_000 });
  await expect(row('photo.png')).toContainText('Причина:');

  // заголовки: из документа (frontmatter, <title>) и из имени файла; правка
  const titleOf = (name: string) => row(name).getByRole('textbox');
  await expect(titleOf('protocol.md')).toHaveValue('Протокол встречи');
  await expect(row('protocol.md')).toContainText('из документа');
  await expect(titleOf('build.html')).toHaveValue('Справка по сборке');
  await expect(titleOf('notes-2026.txt')).toHaveValue('notes-2026');
  await expect(row('notes-2026.txt')).toContainText('из имени файла');
  await titleOf('notes-2026.txt').fill(`Заметки ${run}`);
  await row('build.html').locator('summary').click();
  await expect(row('build.html').locator('pre')).toContainText('cargo build --release');

  // одинаковые заголовки — ошибка у поля, импорт не уходит
  await titleOf('build.html').fill('Протокол встречи');
  await dlg.getByRole('button', { name: /^Импорт \(3\)$/ }).click();
  await expect(row('build.html')).toContainText('Такой же заголовок');
  await titleOf('build.html').fill('Справка по сборке');

  await dlg.getByRole('button', { name: /^Импорт \(3\)$/ }).click();
  const done = dlg.getByRole('region', { name: /Созданные заметки/ });
  await expect(done).toContainText('Созданные заметки — 3', { timeout: 60_000 });
  for (const title of ['Протокол встречи', `Заметки ${run}`, 'Справка по сборке']) {
    await expect(done.getByRole('link', { name: title })).toBeVisible();
  }

  // дерево обновлено: заметки в папке
  await dlg.getByRole('button', { name: 'Готово', exact: true }).click();
  await expect(dlg).toBeHidden();
  const note = t.getByRole('link', { name: 'Протокол встречи' });
  await expect(note).toBeVisible();
  await expect(t.getByRole('link', { name: `Заметки ${run}` })).toBeVisible();

  // заметка: исходный файл — вложением, ссылка в конце
  await note.click();
  const doc = page.locator('.doc');
  await expect(doc).toContainText('Решили перенести выпуск на неделю');
  await expect(doc).toContainText('Исходный файл');

  // экспорт Markdown и PDF из панели заметки
  for (const [label, ext, head] of [
    ['Markdown (.md)', 'md', 'Протокол встречи'],
    ['PDF', 'pdf', '%PDF'],
  ] as const) {
    await page.getByRole('button', { name: 'Экспорт…' }).first().click();
    const ex = page.getByRole('dialog', { name: 'Экспорт заметки' });
    await ex.getByRole('radio', { name: new RegExp(label.replace(/[().]/g, '\\$&')) }).check();
    const [dl] = await Promise.all([page.waitForEvent('download'), ex.getByRole('button', { name: 'Скачать' }).click()]);
    expect(dl.suggestedFilename()).toBe(`Протокол встречи.${ext}`);
    const body = readFileSync(await dl.path());
    if (ext === 'pdf') expect(body.subarray(0, 4).toString('latin1')).toBe(head);
    else expect(body.toString('utf8')).toContain(head);
    await expect(ex).toBeHidden();
  }

  expect(problems, problems.join('\n')).toEqual([]);
});
