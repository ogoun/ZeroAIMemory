// Общая память команды: настройки администратора, предложение записи, подтверждение владельца,
// рассмотрение модератором и публикация копии в пространстве команды.
import { expect, test, type Page } from '@playwright/test';
import { agent, human } from './seed-internal';
import { ADMIN_STATE } from './session';
import { loginChangingPassword } from './login';
import { makePdf } from './docs-fixtures';

const base = () => process.env.E2E_BASE_URL!;
const stamp = () => Date.now().toString(36);

test.use({ storageState: ADMIN_STATE });
test.describe.configure({ mode: 'serial' });

function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected = (r.status() === 401 && path.endsWith('/api/v1/auth/me')) || (r.status() === 404 && path.endsWith('/favicon.ico'));
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

test('team_settings_proposal_review_publish', async ({ page }) => {
  const problems = watch(page);
  const run = stamp();
  const title = `Запись команды ${run}`;
  const source = await agent<{ id: string }>('POST', 'spaces/knowledge/entries', {
    kind: 'insight',
    title,
    body: 'Проверенный на сквозном сценарии вывод без личных данных и секретов.',
    data: { kind: 'gotcha' },
    force: true,
  });

  await page.goto(`${base()}#/admin/team`);
  await expect(page.getByRole('heading', { name: 'Настройки команды' })).toBeVisible();
  await page.getByLabel('Название', { exact: true }).fill(`Команда E2E ${run}`);
  await page.getByLabel('Включить общую память команды').check();
  await page.getByLabel('Все публикации — через модератора').check();
  await page.getByRole('button', { name: 'Сохранить настройки' }).click();
  await expect(page.getByRole('status')).toHaveText('Настройки команды сохранены.');

  const me = await (await page.request.get(`${base()}api/v1/auth/me`)).json() as { user_id: string };
  await page.goto(`${base()}#/u/${me.user_id}/s/knowledge/j/insights/${source.id}`);
  const sourceCard = page.locator('article').filter({ hasText: title }).last();
  await expect(sourceCard.getByRole('heading', { name: title })).toBeVisible();
  await sourceCard.getByRole('button', { name: 'Предложить команде', exact: true }).click();
  const share = page.getByRole('dialog', { name: `Предложить команде: ${title}` });
  await share.getByLabel('Почему пригодится всем').fill('Этот проверенный вывод поможет всей команде повторить результат без лишних ошибок.');
  await share.getByRole('button', { name: 'Отправить предложение' }).click();

  const proposal = page.getByRole('article', { name: 'Предложение команде' });
  await expect(proposal).toBeVisible();
  await expect(proposal).toContainText(`i:${source.id}`);
  await expect(proposal.getByTestId('proposal-status')).toHaveText('ждёт подтверждения владельца');
  await proposal.getByRole('button', { name: 'Отправить команде', exact: true }).click();
  await expect(page.getByTestId('proposals-status')).toHaveText('Отправлено модератору команды.');

  await page.goto(`${base()}#/team`);
  await expect(page.getByRole('heading', { name: `Команда E2E ${run}` })).toBeVisible();
  const reviews = page.getByRole('list', { name: 'Предложения модератору' });
  await reviews.getByRole('button', { name: new RegExp(`i:${source.id}`) }).click();
  const review = page.getByRole('article', { name: 'Карточка рассмотрения' });
  await expect(review.getByRole('heading', { name: title })).toBeVisible();
  await expect(review).toContainText('Проверенный на сквозном сценарии вывод');
  await review.getByRole('button', { name: 'Опубликовать рядом', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: 'Опубликовать рядом?' });
  await confirm.getByRole('button', { name: 'Опубликовать рядом', exact: true }).click();
  await expect(review).toHaveCount(0);
  const notice = await page.getByRole('status').innerText();
  const copy = /^Готово: (i:[0-9A-Z]+)\.$/.exec(notice)?.[1];
  expect(copy, notice).toBeTruthy();
  const published = await agent<{ title: string; body: string }>('GET', `entries/${copy!.slice(2)}`);
  expect(published.title).toBe(title);
  expect(published.body).toContain('Проверенный на сквозном сценарии вывод');

  await page.goto(`${base()}#/u/${me.user_id}/s/team/j/insights/${copy!.slice(2)}`);
  const teamCard = page.getByRole('article', { name: 'Карточка insight' });
  await expect(teamCard.getByRole('heading', { name: title })).toBeVisible();
  await teamCard.getByRole('button', { name: 'Вернуть автору', exact: true }).click();
  const returning = page.getByRole('dialog', { name: 'Вернуть автору' });
  await returning.getByLabel('Причина').fill('Проверка возврата источнику после сквозной публикации.');
  await returning.getByRole('button', { name: 'Вернуть автору', exact: true }).click();
  await expect(teamCard.getByRole('status')).toContainText('Запись возвращена автору');
  const original = await agent<{ status: string }>('GET', `entries/${source.id}`);
  expect(original.status).toBe('active');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('team_two_users_files_search_and_read_role', async ({ page, browser }) => {
  const problems = watch(page);
  const run = stamp();
  const title = `Заметка команды ${run}`;
  const marker = `TEAMPDF${run}`.toUpperCase();
  const pdfName = `документ-${run}.pdf`;
  const pngName = `снимок-${run}.png`;
  const current = await human<{
    rev: number;
    enabled: boolean;
    name: string;
    default_role: string;
    review_all: boolean;
  }>(page, 'GET', 'admin/team');
  await human(page, 'PATCH', 'admin/team', {
    ...current,
    enabled: true,
    default_role: 'read',
    review_all: false,
  });

  const login = `e2e-team-${run}`;
  const firstPassword = `e2e-team-first-${run}`;
  const nextPassword = `e2e-team-next-${run}`;
  const created = await human<{ user: { id: string }; token: { plaintext: string } }>(page, 'POST', 'admin/users', { name: login });
  const member = created.user.id;
  await human(page, 'POST', `admin/users/${member}/password`, { password: firstPassword });
  await human(page, 'PUT', `admin/team/members/${member}`, { role: 'read' });

  const note = await agent<{ id: string }>('POST', 'nodes', {
    space: 'knowledge',
    path: `Команда E2E/${title}`,
    kind: 'note',
    content: `# ${title}\n\nОбщая заметка с документом и снимком.\n`,
  });
  const pdf = makePdf([{ lines: [`${marker} общий документ команды`] }]);
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
    'base64',
  );
  await uploadTeamBlob(note.id, pdfName, 'application/pdf', pdf);
  await uploadTeamBlob(note.id, pngName, 'image/png', png);
  await expect.poll(async () => {
    const files = await agent<{ filename: string; extract_state: string }[]>('GET', `nodes/${note.id}/attachments`);
    return files.find((f) => f.filename === pdfName)?.extract_state;
  }, { timeout: 30_000 }).toBe('done');
  await expect.poll(async () => {
    const files = await agent<{ filename: string; extract_state: string }[]>('GET', `nodes/${note.id}/attachments`);
    return files.some((f) => f.filename === pngName && f.extract_state !== 'pending');
  }, { timeout: 30_000 }).toBe(true);

  const me = await (await page.request.get(`${base()}api/v1/auth/me`)).json() as { user_id: string };
  await page.goto(`${base()}#/u/${me.user_id}/s/knowledge/n/${note.id}`);
  await page.getByRole('button', { name: 'Предложить команде', exact: true }).click();
  const share = page.getByRole('dialog', { name: `Предложить команде: Команда E2E/${title}` });
  await share.getByLabel('Почему пригодится всем').fill('Документ и снимок нужны всей команде для проверки общего сценария.');
  await share.getByRole('button', { name: 'Отправить предложение' }).click();
  const proposal = page.getByRole('article', { name: 'Предложение команде' });
  await expect(proposal).toContainText(pdfName);
  await expect(proposal).toContainText(pngName);
  const accept = proposal.getByRole('button', { name: 'Отправить команде', exact: true });
  await expect(accept).toBeDisabled();
  await proposal.getByLabel('Я просмотрел: паролей, ключей и личного нет').check();
  await expect(accept).toBeEnabled();
  const acceptedResponse = page.waitForResponse((r) => r.request().method() === 'POST' && new URL(r.url()).pathname.endsWith('/accept'));
  await accept.click();
  const accepted = await (await acceptedResponse).json() as { state: string; result_ref: string };
  expect(accepted.state).toBe('published');
  expect(accepted.result_ref).toMatch(/^n:/);
  const copy = accepted.result_ref.slice(2);
  await expect.poll(async () => {
    const files = await agent<{ filename: string; extract_state: string }[]>('GET', `nodes/${copy}/attachments`);
    return files.find((f) => f.filename === pdfName)?.extract_state;
  }, { timeout: 30_000 }).toBe('done');

  const context = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  await loginChangingPassword(context.request, base(), login, firstPassword, nextPassword);
  const memberPage = await context.newPage();
  const memberProblems = watch(memberPage);
  await memberPage.goto(`${base()}#/u/${member}/s/team/n/${copy}`);
  await memberPage.getByRole('tab', { name: /^Вложения/ }).click();
  const attachments = memberPage.getByRole('list', { name: 'Вложения заметки' });
  await expect(attachments.getByRole('link', { name: pdfName, exact: true })).toBeVisible();
  await expect(attachments.getByRole('link', { name: pngName, exact: true })).toBeVisible();
  await expect(memberPage.getByRole('button', { name: 'Править', exact: true })).toHaveCount(0);
  await expect(memberPage.getByRole('button', { name: /^Открепить/ })).toHaveCount(0);

  await attachments.getByRole('link', { name: pdfName, exact: true }).click();
  await expect(memberPage.getByRole('heading', { name: pdfName, exact: true })).toBeVisible();
  const viewer = memberPage.frameLocator('iframe[title="Просмотр PDF"]');
  await expect(viewer.locator('.page[data-page-number="1"] .textLayer')).toContainText(marker, { timeout: 15_000 });
  await memberPage.goBack();
  await memberPage.getByRole('tab', { name: /^Вложения/ }).click();
  await attachments.getByRole('link', { name: pngName, exact: true }).click();
  const image = memberPage.locator('.attview img').first();
  await expect.poll(() => image.evaluate((i: HTMLImageElement) => i.complete ? i.naturalWidth : 0)).toBe(1);

  await memberPage.goto(`${base()}#/u/${member}/s/team/n/${copy}`);
  await memberPage.keyboard.press('Control+k');
  const search = memberPage.getByRole('combobox', { name: 'Поиск по заметкам' });
  await search.fill(marker);
  await expect(memberPage.getByRole('option').filter({ hasText: pdfName })).toBeVisible({ timeout: 20_000 });

  const denied = await fetch(`${base()}api/v1/proposals`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${created.token.plaintext}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ type: 'team', source: `n:${note.id}`, reason: 'Попытка читателя предложить чужую заметку команде.' }),
  });
  expect(denied.status).toBe(403);
  await context.close();
  expect(memberProblems, memberProblems.join('\n')).toEqual([]);
  expect(problems, problems.join('\n')).toEqual([]);
});

async function uploadTeamBlob(node: string, name: string, mime: string, bytes: Buffer): Promise<void> {
  const form = new FormData();
  form.append('node', node);
  form.append('file', new Blob([new Uint8Array(bytes)], { type: mime }), name);
  const response = await fetch(`${base()}api/v1/blobs`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${process.env.E2E_ADMIN_TOKEN!}` },
    body: form,
  });
  if (!response.ok) throw new Error(`POST blobs ${name}: HTTP ${response.status} ${await response.text()}`);
}
