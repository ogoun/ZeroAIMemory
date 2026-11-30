// Очистка истории в WebUI (M8.2 §2.4): «Администрирование → Очистка» — форма сразу на виду
// (пользователь, виды, условие), «Показать, что будет удалено» (таблица чисел по видам), изменённые
// поля выключают «Очистить» до нового предпросмотра, подтверждение в окне (`danger`, фокус на
// «Отмена»), ход и итог очистки той же таблицей; по API — у заметки осталась одна ревизия, старый
// объект корзины удалён навсегда, новый — на месте, в аудите — `admin.purge`. Данные сценария — у
// своего пользователя: общие данные прогона (seed) очистка не трогает.
import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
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

/** REST сессией администратора (cookie из `ADMIN_STATE`, CSRF — из `/auth/me`). */
async function adminApi(rc: APIRequestContext) {
  const me = await rc.get(`${base()}api/v1/auth/me`);
  expect(me.ok(), `auth/me: HTTP ${me.status()}`).toBe(true);
  const { csrf } = (await me.json()) as { csrf: string };
  return async <T = Record<string, unknown>>(method: string, path: string, data?: unknown): Promise<T> => {
    const r = await rc.fetch(`${base()}api/v1/${path}`, { method, headers: { 'X-CSRF-Token': csrf }, data });
    if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
    return (r.status() === 204 ? undefined : await r.json()) as T;
  };
}

/** REST по токену пользователя сценария. */
function tokenApi(rc: APIRequestContext, token: string) {
  return async <T = Record<string, unknown>>(
    method: string,
    path: string,
    data?: unknown,
    headers: Record<string, string> = {},
  ): Promise<T> => {
    const r = await rc.fetch(`${base()}api/v1/${path}`, {
      method,
      headers: { Authorization: `Bearer ${token}`, ...headers },
      data,
    });
    if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
    return (r.status() === 204 ? undefined : await r.json()) as T;
  };
}

test('очистка: предпросмотр, подтверждение, итог', async ({ page }) => {
  const problems = watch(page);
  const call = await adminApi(page.request);
  // пользователь сценария: заметка с тремя ревизиями и две заметки в корзине (старая и новая)
  const name = `e2e-purge-${Date.now()}`;
  const u = await call<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const tok = tokenApi(page.request, u.token.plaintext);
  const note = (path: string, content: string) =>
    tok<{ id: string }>('POST', 'nodes', { space: 'knowledge', path, kind: 'note', content });
  const x = await note('история', '# История\n\nверсия 1\n');
  for (const rev of [1, 2]) {
    await tok('PUT', `nodes/${x.id}`, { content: `# История\n\nверсия ${rev + 1}\n` }, { 'If-Match': String(rev) });
  }
  const old = await note('старая', '# Старая\n');
  const fresh = await note('свежая', '# Свежая\n');
  await tok('DELETE', `nodes/${old.id}`);
  await page.waitForTimeout(20);
  await tok('DELETE', `nodes/${fresh.id}`);

  await page.goto(`${base()}#/admin/purge`);
  await expect(page.getByRole('heading', { name: 'Очистка', exact: true })).toBeVisible();
  const sub = page.getByRole('navigation', { name: 'Администрирование' });
  await expect(sub.getByRole('link', { name: 'Очистка' })).toHaveAttribute('aria-current', 'page');
  // форма — сразу на виду; без вида — подсказка, а не запрос
  const form = page.getByRole('form', { name: 'Что очищать' });
  await form.getByRole('button', { name: 'Показать, что будет удалено' }).click();
  await expect(page.getByRole('alert')).toContainText('Выберите, что очищать');
  await expect(form.getByRole('button', { name: 'Очистить…' })).toBeDisabled();

  await form.getByLabel('Пользователь').selectOption({ label: name });
  await form.getByRole('checkbox', { name: /^Версии заметок/ }).check();
  await form.getByRole('checkbox', { name: /^Корзина/ }).check();
  await form.getByRole('radio', { name: 'Оставить N последних' }).check();
  await form.getByLabel('N — сколько последних оставить').fill('1');
  await form.getByRole('button', { name: 'Показать, что будет удалено' }).click();

  const planned = page.getByRole('table', { name: 'Будет удалено' });
  await expect(planned).toBeVisible();
  const row = planned.locator(`tr[data-user="${u.user.id}"]`);
  await expect(row).toContainText(name);
  await expect(row.locator('td')).toHaveText([new RegExp(name), '2', '1']);
  // поля изменились — «Очистить» выключена до нового предпросмотра
  await form.getByLabel('N — сколько последних оставить').fill('2');
  await expect(page.getByText('Условия изменились после предпросмотра')).toBeVisible();
  await expect(form.getByRole('button', { name: 'Очистить…' })).toBeDisabled();
  await form.getByLabel('N — сколько последних оставить').fill('1');
  await expect(form.getByRole('button', { name: 'Очистить…' })).toBeEnabled();

  await form.getByRole('button', { name: 'Очистить…' }).click();
  const dlg = page.getByRole('dialog', { name: 'Очистить навсегда?' });
  await expect(dlg).toBeVisible();
  await expect(dlg).toContainText('Версии заметок — 2 строки');
  await expect(dlg).toContainText('Корзина — 1 объект');
  await expect(dlg).toContainText('до ротации копий');
  // опасное действие: фокус — на «Отмена»
  await expect(dlg.getByRole('button', { name: 'Отмена' })).toBeFocused();
  await dlg.getByRole('button', { name: 'Очистить', exact: true }).click();
  await expect(dlg).toBeHidden();

  await expect(page.getByTestId('purge-last-run')).toContainText('Готово', { timeout: 30_000 });
  await expect(page.getByTestId('purge-last-run')).toContainText('удалено 3');
  const done = page.getByRole('table', { name: 'Удалено' });
  await expect(done.locator(`tr[data-user="${u.user.id}"] td`)).toHaveText([new RegExp(name), '2', '1']);
  // предпросмотр после итога снят
  await expect(page.getByRole('table', { name: 'Будет удалено' })).toHaveCount(0);

  // по API: одна ревизия, старая заметка удалена навсегда, свежая — в корзине
  const revs = await tok<{ rev: number }[]>('GET', `nodes/${x.id}/revisions`);
  expect(revs.map((r) => r.rev)).toEqual([3]);
  const trash = JSON.stringify(await tok('GET', 'trash'));
  expect(trash).not.toContain(old.id);
  expect(trash).toContain(fresh.id);
  const audit = await call<{ items: { action: string; details: { kinds: string[]; keep_last: number } }[] }>(
    'GET',
    'admin/audit?action=admin.purge&limit=5',
  );
  expect(audit.items[0]?.details.kinds).toEqual(['revisions', 'trash']);
  expect(audit.items[0]?.details.keep_last).toBe(1);
  // пояснение о копиях и VACUUM — на странице
  await expect(page.getByText('В уже сделанных копиях удалённое остаётся')).toBeVisible();
  expect(problems).toEqual([]);
});
