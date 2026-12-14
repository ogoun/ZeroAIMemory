// Правила проекта в WebUI (M9.1, спецификация docs/specs/2026-12-07-project-rules.md §10, §17.3):
// - дерево: у решения первым пунктом (до журналов) строка «Rules»; папки `rules` нет — «Пусто», не
//   ошибка; «Новое правило» создаёт `rules/<имя>`, корень решения папку `rules` не показывает;
// - плашка «много правил» у строки «Rules» решения при пороге 1 (пороги — свои, счёт — отдельно);
// - «Предложения»: цель кандидата в строке и карточке, смена цели при принятии (поле «Куда»), ссылка
//   на заметку — в пространство цели; отказ — тексты цели;
// - перенос правила со страницы заметки: «В проект…» из Rules и «В общие» из `rules/` решения;
// - участник `ro` видит «Rules» решения без меню.
// Данные — REST: решение и кандидаты — токен администратора (агент), правила и пороги — сессия
// человека (агенту запись в `rules/` закрыта).
import { expect, request as pwRequest, test, type Browser, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { loginChangingPassword } from './login';
import { agent, human } from './seed-internal';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const stamp = () => Date.now().toString(36);

test.use({ storageState: ADMIN_STATE });
test.describe.configure({ mode: 'serial' });

const GUID = randomUUID();
const NAME = `Правила проекта E2E ${stamp()}`;
const RULE = 'стиль';

/** Ошибки JS и неожиданные HTTP-ответы; 404 дерева `rules` решения — ожидаемый («Пусто»). */
function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const u = new URL(r.url());
    const expected =
      (r.status() === 404 && u.pathname.endsWith('/favicon.ico')) ||
      (r.status() === 404 && u.pathname.endsWith('/tree') && u.searchParams.get('path') === 'rules');
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${u.pathname}`);
  });
  return problems;
}

const tree = (p: Page) => p.locator('nav[aria-label="Дерево заметок"]');
const rulesList = (p: Page, name = NAME) => tree(p).getByRole('list', { name: `Правила проекта: ${name}`, exact: true });
const card = (p: Page) => p.getByRole('article', { name: 'Карточка кандидата' });

/** Дерево своего пользователя: раскрыть Solutions и решение `name`. */
async function openSolution(p: Page, name = NAME) {
  await p.goto(base());
  await tree(p).getByRole('button', { name: 'Развернуть Solutions', exact: true }).click();
  await tree(p).getByRole('button', { name: `Развернуть ${name}`, exact: true }).click();
  await expect(rulesList(p, name)).toBeVisible();
}

/** Правило проекта решения `GUID` от имени человека (сессия страницы). */
const humanRule = (p: Page, path: string, text: string) =>
  human<{ id: string; path: string }>(p, 'POST', 'nodes', { space: GUID, path: `rules/${path}`, kind: 'note', content: `# ${path}\n\n${text}\n` });

const myId = async (p: Page) => (await human<{ user_id: string }>(p, 'GET', 'auth/me')).user_id;

test.beforeAll(async () => {
  await agent('POST', 'solutions', { agent_solution_id: GUID, name: NAME });
});

/** Порог `rules.warn_count` администратора до `project_rules_heavy_plaque`: возвращается после
 * теста своим контекстом сессии (`ADMIN_STATE`) — и когда страница теста уже закрыта (срок теста). */
let warnBefore: number | undefined;
test.afterEach(async () => {
  if (warnBefore === undefined) return;
  const rc = await pwRequest.newContext({ baseURL: base(), storageState: ADMIN_STATE });
  try {
    const { csrf } = (await (await rc.get('api/v1/auth/me')).json()) as { csrf: string };
    const data = { rules: { warn_count: warnBefore } };
    const r = await rc.fetch('api/v1/auth/settings', { method: 'PATCH', headers: { 'X-CSRF-Token': csrf }, data });
    if (!r.ok()) throw new Error(`PATCH auth/settings: HTTP ${r.status()} ${await r.text()}`);
    warnBefore = undefined;
  } finally {
    await rc.dispose();
  }
});

test('project_rules_tree_row_first_empty', async ({ page }) => {
  const problems = watch(page);
  await openSolution(page);
  const list = rulesList(page);
  // первым пунктом под решением, до журналов
  const order = await list.evaluate((e) => ({
    first: e.parentElement?.querySelector(':scope > ul') === e,
    next: e.nextElementSibling?.getAttribute('aria-label'),
  }));
  expect(order).toEqual({ first: true, next: `Журналы: ${NAME}` });
  const label = list.getByRole('button', { name: 'Rules', exact: true });
  await expect(label).toHaveAttribute('title', 'Правила проекта: в начале каждой сессии этого проекта');
  // папки `rules` ещё нет: 404 дерева — «Пусто», не ошибка
  await list.getByRole('button', { name: 'Развернуть Rules', exact: true }).click();
  await expect(list.getByText('Пусто', { exact: true })).toBeVisible();
  await expect(list.getByRole('alert')).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('project_rules_new_rule_root_without_rules', async ({ page }) => {
  const problems = watch(page);
  await openSolution(page);
  const list = rulesList(page);
  await list.getByRole('button', { name: `Действия: Rules ${NAME}`, exact: true }).click();
  await expect(page.getByRole('menu').getByRole('menuitem')).toHaveText(['Новое правило']);
  await page.getByRole('menuitem', { name: 'Новое правило' }).click();
  const d = page.getByRole('dialog', { name: 'Новое правило' });
  await d.getByLabel('Имя').fill(RULE);
  await d.getByRole('button', { name: 'Создать', exact: true }).click();
  await expect(d).toBeHidden();
  // заметка — `rules/<имя>` решения, папку завёл сервер; страница заметки открыта
  const n = await agent<{ node: { id: string } }>('GET', `nodes/by-path?space=${GUID}&path=${encodeURIComponent(`rules/${RULE}`)}&format=json`);
  await expect(page).toHaveURL(new RegExp(`/s/${GUID}/n/${n.node.id}$`));
  await expect(list.getByRole('link', { name: RULE, exact: true })).toBeVisible();
  // своё правило проекта — «В общие» рядом с «Экспорт…»
  await expect(page.locator('main').getByRole('button', { name: 'В общие', exact: true })).toBeVisible();
  // корень решения — без папки `rules`: она строкой «Rules»
  await expect(tree(page).getByRole('button', { name: 'Действия: rules', exact: true })).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('project_rules_heavy_plaque', async ({ page }) => {
  const problems = watch(page);
  await page.goto(base());
  warnBefore ??= (await human<{ rules?: { warn_count: number } }>(page, 'GET', 'auth/settings')).rules?.warn_count ?? 10;
  // второе правило: при пороге 1 правил проекта «много»
  await humanRule(page, `второе-${stamp()}`, 'Второе правило проекта для плашки.');
  await human(page, 'PATCH', 'auth/settings', { rules: { warn_count: 1 } });
  await openSolution(page);
  const list = rulesList(page);
  const tag = list.getByRole('button', { name: /^Rules/ }).locator('.tag.heavy');
  await expect(tag).toHaveText('много правил');
  await expect(tag).toHaveAttribute('title', /^Правил проекта много: 2, L1 в сумме ≈ \d+ токен/);
  await list.getByRole('button', { name: 'Развернуть Rules', exact: true }).click();
  const note = list.getByRole('note').filter({ hasText: 'Правил проекта много' });
  await expect(note).toContainText('дайджест каждой сессии проекта выдаёт их сверх бюджета');
  await expect(note.getByRole('link', { name: 'Настройки' })).toHaveAttribute('href', '#/agent-setup#rules');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('project_rules_proposal_target', async ({ page }) => {
  const problems = watch(page);
  const reason = 'Повторялось в сессиях этого проекта — это его соглашение, а не общее поведение агента.';
  // кандидат с целью «проект»: адрес и цель в строке и карточке, отказ — тексты проекта
  const pPath = `e2e/проект-${stamp()}`;
  const pid = (
    await agent<{ proposal: string }>('POST', 'proposals', {
      type: 'rule',
      scope: 'project',
      solution: GUID,
      path: pPath,
      content: 'Миграции этого проекта — только вперёд, без отката схемы.',
      reason,
    })
  ).proposal;
  await page.goto(`${base()}#/proposals`);
  const row = page.locator(`li[data-proposal="${pid}"]`);
  await expect(row.getByRole('button', { name: `solution:/rules/${pPath}`, exact: true })).toBeVisible();
  await expect(row.getByTestId('row-target')).toHaveText(`Проект «${NAME}»`);
  await row.getByRole('button', { name: `solution:/rules/${pPath}`, exact: true }).click();
  await expect(card(page).getByRole('heading', { name: `solution:/rules/${pPath}` })).toBeVisible();
  await expect(card(page).getByTestId('card-target')).toHaveText(`Проект «${NAME}»`);
  await expect(card(page).getByRole('button', { name: 'Добавить в правила проекта', exact: true })).toBeVisible();
  await card(page).getByRole('button', { name: 'Не добавлять', exact: true }).click();
  const dd = page.getByRole('dialog', { name: 'Не добавлять в правила проекта', exact: true });
  await expect(dd).toContainText('Правила проекта не меняются');
  await dd.getByRole('button', { name: 'Не добавлять', exact: true }).click();
  await expect(dd).toBeHidden();
  await expect(page.getByTestId('proposals-status')).toHaveText(`Не добавлено: solution:/rules/${pPath}.`);

  // кандидат в общие → принят в проект: поле «Куда», адрес и ссылка — по новой цели
  const aPath = `e2e/в-проект-${stamp()}`;
  const aid = (
    await agent<{ proposal: string }>('POST', 'proposals', {
      type: 'rule',
      path: aPath,
      content: 'Перед правкой схемы базы — запись в журнале миграций проекта.',
      reason,
    })
  ).proposal;
  await page.goto(`${base()}#/proposals/${aid}`);
  await expect(card(page).getByTestId('card-target')).toHaveText('Общие (Rules)');
  await card(page).getByRole('button', { name: 'Добавить в Rules', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Добавить правило', exact: true });
  const where = d.getByLabel('Куда');
  await expect(where).toHaveValue('all');
  // своя цель — сумма по ней (у второго варианта строки тот же `data-testid`)
  await expect(d.getByTestId('proposal-tokens')).toBeVisible();
  await expect(d.getByTestId('proposal-tokens')).toHaveText(
    /^Rules в каждой сессии: [\d ]+ → [\d ]+ токен(?:а|ов)? \(\+[\d ]+\)$/,
  );
  await where.selectOption({ label: `Проект «${NAME}»` });
  // другая цель: подписи — проекта, сумма токенов — посчитается при принятии
  await expect(d.getByLabel('Путь в правилах проекта')).toHaveValue(aPath);
  await expect(d.getByTestId('proposal-tokens')).toHaveText('Сумма для выбранной цели посчитается при принятии');
  await d.getByRole('button', { name: 'Добавить в правила проекта', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(page.getByTestId('proposals-status')).toHaveText(`Добавлено в правила проекта: solution:/rules/${aPath}.`);
  const n = await agent<{ node: { id: string } }>('GET', `nodes/by-path?space=${GUID}&path=${encodeURIComponent(`rules/${aPath}`)}&format=json`);
  const p = await agent<{ status: string; result_ref: string; scope: string; solution: string }>('GET', `proposals/${aid}`);
  expect(p).toMatchObject({ status: 'accepted', result_ref: `n:${n.node.id}`, scope: 'project', solution: GUID });
  // в «принятых» — цель проекта и ссылка в решение
  await page.getByLabel('Статус кандидатов').selectOption('accepted');
  await page.locator(`li[data-proposal="${aid}"]`).getByRole('button').first().click();
  await expect(card(page).getByTestId('card-target')).toHaveText(`Проект «${NAME}»`);
  const link = card(page).getByRole('link', { name: `n:${n.node.id}` });
  await link.click();
  await expect(page).toHaveURL(new RegExp(`/s/${GUID}/n/${n.node.id}$`));
  expect(problems, problems.join('\n')).toEqual([]);
});

test('project_rules_move_to_project_and_back', async ({ page }) => {
  const problems = watch(page);
  await page.goto(base());
  const me = await myId(page);
  const path = `e2e-перенос/${stamp()}`;
  const src = await human<{ id: string }>(page, 'POST', 'nodes', {
    space: 'rules',
    path,
    kind: 'note',
    content: '# Перенос\n\nПравило переезжает в проект и обратно.\n',
  });
  await page.goto(`${base()}#/u/${me}/s/rules/n/${src.id}`);
  const main = page.locator('main');
  // «В проект…»: своё решение, путь — тот же
  await main.getByRole('button', { name: 'В проект…', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Перенести правило в проект', exact: true });
  // выбор — по роли: имя поля включает текст выбранного пункта («Проект — выберите проект —»)
  await d.getByRole('combobox').selectOption({ label: `Проект «${NAME}»` });
  await expect(d.getByLabel('Путь правила')).toHaveValue(path);
  await d.getByRole('button', { name: 'Перенести', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`/s/${GUID}/n/[^/]+$`));
  await expect(main.getByTestId('rule-moved')).toHaveText(`Правило перенесено: solution:/rules/${path}`);
  // источник — в корзине: в Rules его нет
  const gone = await fetch(`${base()}api/v1/nodes/by-path?space=rules&path=${encodeURIComponent(path)}&format=json`, {
    headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` },
  });
  expect(gone.status).toBe(404);

  // «В общие»: подтверждение — дословно
  await main.getByRole('button', { name: 'В общие', exact: true }).click();
  const c = page.getByRole('dialog', { name: 'Перенести правило в Rules', exact: true });
  await expect(c).toContainText('Перенести правило в Rules? Оно будет в каждой сессии всех ваших проектов. Источник уйдёт в корзину.');
  await c.getByRole('button', { name: 'Перенести', exact: true }).click();
  await expect(c).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`/s/rules/n/[^/]+$`));
  await expect(main.getByTestId('rule-moved')).toHaveText(`Правило перенесено: rules:/${path}`);
  expect(problems, problems.join('\n')).toEqual([]);
});

/** Участник `ro` решения `GUID`: одобрение, пароль, вход со сменой пароля (как в readonly.spec). */
async function readonlyMember(browser: Browser, page: Page) {
  const me = (await (await page.request.get(`${base()}api/v1/auth/me`)).json()) as { csrf: string };
  const admin = async <T>(method: string, path: string, data?: unknown) => {
    const r = await page.request.fetch(`${base()}api/v1/${path}`, { method, headers: { 'X-CSRF-Token': me.csrf }, data });
    if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
    return (r.status() === 204 ? undefined : await r.json()) as T;
  };
  const name = `e2e-project-rules-ro-${stamp()}`;
  const pass = ['e2e', 'project', 'rules', '1'].join('-');
  const pass2 = ['e2e', 'project', 'rules', '2'].join('-');
  const u = await admin<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  const req = await ctx.request.post(`${base()}api/v1/solutions`, {
    headers: { Authorization: `Bearer ${u.token.plaintext}` },
    data: { agent_solution_id: GUID, name: NAME },
  });
  expect(req.status()).toBe(202);
  await admin('POST', `solutions/${GUID}/access/${u.user.id}/approve`, { access: 'ro' });
  await admin('POST', `admin/users/${u.user.id}/password`, { password: pass });
  await loginChangingPassword(ctx.request, base(), name, pass, pass2);
  const state = await ctx.storageState();
  await ctx.close();
  return state;
}

test('project_rules_readonly_member_no_menu', async ({ browser, page }) => {
  await page.goto(base());
  const state = await readonlyMember(browser, page);
  const ctx = await browser.newContext({ storageState: state });
  try {
    const p = await ctx.newPage();
    const problems = watch(p);
    await openSolution(p);
    const list = rulesList(p);
    // строка «Rules» есть, меню нет: ни «⋯», ни контекстного меню
    await expect(list.getByRole('button', { name: 'Rules', exact: true })).toBeVisible();
    await expect(list.getByRole('button', { name: `Действия: Rules ${NAME}`, exact: true })).toHaveCount(0);
    await list.getByRole('button', { name: 'Rules', exact: true }).click({ button: 'right' });
    await expect(p.getByRole('menu')).toHaveCount(0);
    // правила владельца — читаются
    await list.getByRole('button', { name: 'Развернуть Rules', exact: true }).click();
    await expect(list.getByRole('link', { name: RULE, exact: true })).toBeVisible();
    await list.getByRole('link', { name: RULE, exact: true }).click();
    await expect(p.locator('main').getByTestId('read-only')).toBeVisible();
    await expect(p.locator('main').getByRole('button', { name: 'В общие', exact: true })).toHaveCount(0);
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    await ctx.close();
  }
});

test('project_rules_setup_hint', async ({ page }) => {
  const problems = watch(page);
  await page.goto(`${base()}#/agent-setup`);
  await expect(page.getByTestId('setup-rules-project')).toHaveText(
    'Пороги действуют на Rules и отдельно на правила каждого проекта.',
  );
  expect(problems, problems.join('\n')).toEqual([]);
});
