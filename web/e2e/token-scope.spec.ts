// Токены по проектам (M8.2 §1.5): блок «Доступ» форм выпуска — «Все проекты и глобальная область»
// по умолчанию, «Выбранные» с флажками проектов пользователя и «Глобальная область (Knowledge)»;
// пустой выбор — ошибка под блоком без запроса; выпущенный ограниченный токен — колонкой «Доступ»
// в списке и 403 `/problems/token-scope` вне своей области. «Аккаунт» → «Мои токены» и
// «Администрирование» → «Пользователи».
import { expect, request as pwRequest, test, type APIRequestContext, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { ADMIN_STATE } from './session';

test.use({ storageState: ADMIN_STATE });

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');

/** REST по токену администратора (агент). */
async function api<T = Record<string, unknown>>(method: string, path: string, body?: unknown, token = env('E2E_ADMIN_TOKEN')): Promise<{ status: number; json: T }> {
  const r = await fetch(`${base()}api/v1/${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await r.text();
  return { status: r.status, json: (text ? JSON.parse(text) : {}) as T };
}

/** Ошибки JS и ответы ≥ 400 страницы. */
function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    if (r.status() >= 400) problems.push(`HTTP ${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`);
  });
  return problems;
}

/** Выпущенный токен из окна «Подключения агента»; окно закрывается. */
async function issuedToken(page: Page, owner?: string): Promise<string> {
  await expect(page).toHaveURL(/#\/agent-setup$/);
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('Владелец токена');
  if (owner) await expect(dialog).toContainText(owner);
  const plain = await dialog.getByLabel('Токен').inputValue();
  expect(plain).toMatch(/^zam_[0-9A-Za-z]{40}$/);
  await dialog.getByRole('button', { name: 'Закрыть' }).click();
  return plain;
}

const sessions: APIRequestContext[] = [];
test.afterAll(async () => {
  for (const s of sessions.splice(0)) await s.dispose();
});

test('«Мои токены»: «Доступ» — по умолчанию всё, выбранный проект, колонка «Доступ», 403 вне области', async ({ page }) => {
  const problems = watch(page);
  const tag = Date.now();
  const [a, b] = [randomUUID(), randomUUID()];
  const [na, nb] = [`Доступ А ${tag}`, `Доступ Б ${tag}`];
  for (const [g, n] of [[a, na], [b, nb]]) {
    expect((await api('POST', 'solutions', { agent_solution_id: g, name: n })).status).toBe(201);
  }
  const posts: string[] = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().endsWith('/api/v1/auth/tokens')) posts.push(r.postData() ?? '');
  });
  await page.goto(`${base()}#/account`);
  const form = page.getByRole('form', { name: 'Выпуск токена' });
  const scope = form.getByRole('group', { name: 'Доступ' });
  // блок на виду, по умолчанию — всё
  await expect(scope).toBeVisible();
  await expect(scope.getByLabel('Все проекты и глобальная область')).toBeChecked();
  await expect(scope.getByText('Rules видны любому токену.', { exact: false })).toBeVisible();
  await form.getByLabel('Название токена').fill(`e2e-scope-${tag}`);
  await scope.getByLabel('Выбранные').check();
  const picks = scope.getByRole('group', { name: 'Проекты и глобальная область токена' });
  await expect(picks.getByLabel(na)).toBeVisible();
  await expect(picks.getByLabel('Глобальная область (Knowledge)')).not.toBeChecked();
  // пустой выбор — ошибка под блоком, фокус на первом флажке, запроса нет
  await form.getByRole('button', { name: 'Выпустить токен' }).click();
  await expect(scope.getByRole('alert')).toHaveText('Выберите хотя бы один проект или глобальную область — иначе токен ни к чему');
  await expect(picks.getByRole('checkbox').first()).toBeFocused();
  expect(posts).toEqual([]);
  await picks.getByLabel(na).check();
  await expect(scope.getByRole('alert')).toHaveCount(0);
  await form.getByRole('button', { name: 'Выпустить токен' }).click();
  const tok = await issuedToken(page);
  expect(posts.length).toBe(1);
  expect(JSON.parse(posts[0]).scope).toEqual({ solutions: [a], knowledge: false });
  // область действует: свой проект — 200, другой — 403 token-scope с именем, Knowledge — 403
  expect((await api('GET', `spaces/${a}/tree`, undefined, tok)).status).toBe(200);
  const denied = await api<{ type: string; detail: string; agent_solution_id: string }>('GET', `spaces/${b}/tree`, undefined, tok);
  expect(denied.status).toBe(403);
  expect(denied.json.type).toBe('/problems/token-scope');
  expect(denied.json.detail).toContain(`«${nb}»`);
  expect(denied.json.agent_solution_id).toBe(b);
  expect((await api('GET', 'spaces/knowledge/tree', undefined, tok)).status).toBe(403);
  expect((await api('GET', 'spaces/rules/tree', undefined, tok)).status).toBe(200);
  // список — колонки «Режим» и «Доступ»; токен «всё» — «всё»
  await page.goto(`${base()}#/account`);
  const table = page.getByRole('table', { name: 'Мои токены' });
  await expect(table.getByRole('columnheader', { name: 'Режим' })).toBeVisible();
  await expect(table.getByRole('columnheader', { name: 'Доступ' })).toBeVisible();
  const row = table.locator(`tr[data-token="e2e-scope-${tag}"]`);
  await expect(row.getByTestId('token-scope-cell')).toHaveText(na);
  await expect(table.locator('tr[data-token]').first().getByTestId('token-scope-cell')).toBeVisible();
  // после выпуска блок снова «всё»; второй токен «всё» — колонка «всё»
  const form2 = page.getByRole('form', { name: 'Выпуск токена' });
  await expect(form2.getByRole('group', { name: 'Доступ' }).getByLabel('Все проекты и глобальная область')).toBeChecked();
  await form2.getByLabel('Название токена').fill(`e2e-all-${tag}`);
  await form2.getByRole('button', { name: 'Выпустить токен' }).click();
  const all = await issuedToken(page);
  expect(JSON.parse(posts[1]).scope).toBeUndefined();
  expect((await api('GET', `spaces/${b}/tree`, undefined, all)).status).toBe(200);
  await page.goto(`${base()}#/account`);
  await expect(page.locator(`tr[data-token="e2e-all-${tag}"]`).getByTestId('token-scope-cell')).toHaveText('всё');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('«Пользователи»: токен пользователю — только глобальная область, колонка «Knowledge»', async ({ page }) => {
  const problems = watch(page);
  const tag = Date.now();
  const rc = await pwRequest.newContext({ baseURL: base(), storageState: ADMIN_STATE });
  sessions.push(rc);
  const me = (await (await rc.get('api/v1/auth/me')).json()) as { csrf: string; user_id: string };
  const user = `e2e-scope-user-${tag}`;
  const created = await rc.post('api/v1/admin/users', { headers: { 'X-CSRF-Token': me.csrf }, data: { name: user } });
  expect(created.status()).toBe(201);
  await page.goto(`${base()}#/admin`);
  const urow = page.getByRole('row').filter({ hasText: user });
  await urow.getByRole('button', { name: 'Токены' }).click();
  const form = page.getByRole('form', { name: 'Выпуск токена' });
  const scope = form.getByRole('group', { name: 'Доступ' });
  await expect(scope).toBeVisible();
  await scope.getByLabel('Выбранные').check();
  await expect(form).toContainText(user);
  // у нового пользователя проектов нет — только глобальная область
  await expect(scope.getByText('Проектов нет — доступна только глобальная область.')).toBeVisible();
  await form.getByLabel('Название токена').fill(`e2e-k-${tag}`);
  await scope.getByLabel('Глобальная область (Knowledge)').check();
  await form.getByRole('button', { name: 'Выпустить токен' }).click();
  const tok = await issuedToken(page, user);
  expect((await api('GET', 'spaces/knowledge/tree', undefined, tok)).status).toBe(200);
  // новый проект ограниченный токен не подключает
  const reg = await api<{ type: string }>('POST', 'solutions', { agent_solution_id: randomUUID(), name: `Чужой ${tag}` }, tok);
  expect(reg.status).toBe(403);
  expect(reg.json.type).toBe('/problems/token-scope');

  // A link to another user's rules reuses the setup page. Commands must drop
  // the previous credential even if a setup request is still in flight.
  const hasToken = () => page.evaluate((value) => document.body.innerText.includes(value), tok);
  await expect.poll(hasToken).toBe(true);
  await page.evaluate((uid) => { location.hash = '#/agent-setup?user=' + uid + '#rules'; }, me.user_id);
  await expect(page.getByRole('combobox', { name: 'Пользователь', exact: true })).toHaveValue(me.user_id);
  await expect(page.getByRole('button', { name: 'Отозвать этот токен' })).toHaveCount(0);
  await expect.poll(hasToken).toBe(false);
  await page.getByRole('link', { name: 'Администрирование' }).click();
  await page.getByRole('row').filter({ hasText: user }).getByRole('button', { name: 'Токены' }).click();
  await expect(page.locator(`tr[data-token="e2e-k-${tag}"]`).getByTestId('token-scope-cell')).toHaveText('Knowledge');
  // токен при создании пользователя — «всё»
  await expect(page.locator('tr[data-token="default"]').getByTestId('token-scope-cell')).toHaveText('всё');
  expect(problems, problems.join('\n')).toEqual([]);
});
