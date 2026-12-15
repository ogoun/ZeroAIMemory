// Посредник памяти в WebUI (M9.1 §6.3, признак `memory_proxy`): умолчание администратора
// «Посредник памяти: включать при подключении проекта» в «Настройках»; «Контекст агентов» проекта
// в «Моих решениях» пользователя (три агента, выбор и сохранение всех режимов со статусом,
// тело `PUT` — только `default`, `agents`, `limit_tokens`); раздел «Посредник памяти» на
// «Подключении агента»; расход модели по шагам в карточке сессии и за 7 дней по агентам на
// «Сессиях»; без признака — ничего нового и ни одного запроса посредника.
import { expect, test, type APIRequestContext, type BrowserContext, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { loginChangingPassword } from './login';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');

test.use({ storageState: ADMIN_STATE });

/** Ошибки JS и неожиданные HTTP-ответы страницы. */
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

/** Запросы администратора сессией WebUI (CSRF из `auth/me`). */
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

/** Сервер без признака `memory_proxy` (старый сервер): `/health` без него. */
async function withoutFeature(page: Page) {
  await page.route('**/api/v1/health', async (route) => {
    const r = await route.fetch();
    const j = await r.json();
    j.features = (j.features ?? []).filter((f: string) => f !== 'memory_proxy');
    await route.fulfill({ response: r, json: j });
  });
}

test('proxy_default_checkbox', async ({ page }) => {
  const problems = watch(page);
  await page.goto(`${base()}#/admin/settings`);
  await expect(page.getByRole('heading', { level: 2, name: 'Настройки' })).toBeVisible();
  const box = page.getByRole('checkbox', { name: /Посредник памяти: включать при подключении проекта/ });
  // нет строки — `false` (§6.1)
  await expect(box).not.toBeChecked();
  await expect(page.getByTestId('proxy-default-note')).toContainText('zam init');
  try {
    await box.check();
    await expect(page.getByText('Посредник памяти включается при подключении проекта.')).toBeVisible();
    await page.reload();
    await expect(box).toBeChecked();
    // то же умолчание приходит клиенту в `/agent-setup` (`zam init` без `--proxy`)
    const setup = await page.request.get(`${base()}api/v1/agent-setup?agent=claude&solution=new&mcp=true&hooks=true&lang=ru`);
    expect(setup.ok()).toBe(true);
    expect(((await setup.json()) as { proxy?: { default_enabled: boolean } }).proxy).toEqual({ default_enabled: true });
  } finally {
    // сервер e2e общий: умолчание — снова «не включать» и при падении посередине
    const call = await adminApi(page.request);
    await call('PATCH', 'admin/settings', { proxy: { default_enabled: false } });
  }
  expect(problems, problems.join('\n')).toEqual([]);
});

/** Пользователь (не администратор) со своим решением: вход со сменой пароля в контексте `ctx`
 * (его создаёт и закрывает тест — и при сбое входа); токен и GUID решения. */
async function owner(ctx: BrowserContext, page: Page) {
  const call = await adminApi(page.request);
  const name = `e2e-proxy-${Date.now().toString(36)}`;
  const pass = ['e2e', 'proxy', 'pass', '1'].join('-');
  const pass2 = ['e2e', 'proxy', 'pass', '2'].join('-');
  const u = await call<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const guid = randomUUID();
  const sol = `Посредник E2E ${Date.now().toString(36)}`;
  const reg = await ctx.request.post(`${base()}api/v1/solutions`, {
    headers: { Authorization: `Bearer ${u.token.plaintext}` },
    data: { agent_solution_id: guid, name: sol },
  });
  expect(reg.status(), await reg.text()).toBe(201);
  await call('POST', `admin/users/${u.user.id}/password`, { password: pass });
  // лимит входа общий у спек прогона — вход с повтором при 429 (`login.ts`)
  await loginChangingPassword(ctx.request, base(), name, pass, pass2);
  return { ctx, guid, sol, token: u.token.plaintext };
}

/** Одобренный участник ro общего решения `guid`; возвращает его токен агента. */
async function callMember(page: Page, request: APIRequestContext, guid: string) {
  const call = await adminApi(page.request);
  const u = await call<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', {
    name: `e2e-proxy-member-${Date.now().toString(36)}`,
  });
  const r = await request.post(`${base()}api/v1/solutions`, {
    headers: { Authorization: `Bearer ${u.token.plaintext}` },
    data: { agent_solution_id: guid, name: 'Общее решение посредника E2E' },
  });
  expect(r.status(), await r.text()).toBe(202);
  await call('POST', `solutions/${guid}/access/${u.user.id}/approve`, { access: 'ro' });
  return u.token.plaintext;
}

test('proxy_context_user', async ({ page, browser }) => {
  const uctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  try {
    const o = await owner(uctx, page);
    const up = await o.ctx.newPage();
    const problems = watch(up);
    await up.goto(`${base()}#/my/solutions`);
    await expect(up.getByRole('heading', { level: 2, name: 'Мои решения' })).toBeVisible();
    const row = up.locator(`tr[data-solution="${o.guid}"]`);
    await expect(row).toContainText(o.sol);
    const open = row.getByRole('button', { name: 'Контекст агентов' });
    await open.click();
    await expect(open).toHaveAttribute('aria-expanded', 'true');
    const ctx = up.getByRole('region', { name: `Контекст агентов ${o.sol}` });
    // три агента; выбора ещё нет — у всех «Обычный»
    const agents = ctx.getByRole('table', { name: 'Режим по агентам' });
    await expect(agents.locator('tbody tr')).toHaveCount(3);
    for (const a of ['Claude Code', 'Codex', 'Kimi Code']) await expect(agents).toContainText(a);
    await expect(agents.getByTestId('proxy-effective')).toHaveText(['Обычный', 'Обычный', 'Обычный']);
    await expect(ctx.getByRole('radio', { name: /Обычный/ })).toBeChecked();
    const memory = ctx.getByRole('radio', { name: /Чистая память/ });
    const limit = ctx.getByRole('radio', { name: /Сжатие по лимиту токенов/ });
    await expect(memory).toBeEnabled();
    await expect(limit).toBeEnabled();
    const save = ctx.getByRole('button', { name: 'Сохранить' });
    await expect(save).toBeDisabled();
    // «Чистая память» — реальный выбор и строгое тело PUT без служебных полей ответа
    await memory.check();
    const putMemory = up.waitForRequest(
      (r) => r.method() === 'PUT' && new URL(r.url()).pathname.endsWith(`/solutions/${o.guid}/proxy`),
    );
    await save.click();
    const bodyMemory = JSON.parse((await putMemory).postData() ?? '{}') as Record<string, unknown>;
    expect(Object.keys(bodyMemory).sort()).toEqual(['agents', 'default', 'limit_tokens']);
    expect(bodyMemory).toEqual({ default: 'memory', agents: {}, limit_tokens: {} });
    await expect(ctx.getByRole('status')).toHaveText('Сохранено. Новый режим действует с ближайшего нового сообщения агенту.');
    await expect(agents.getByTestId('proxy-effective')).toHaveText(['Чистая память', 'Чистая память', 'Чистая память']);
    const settings = async () => {
      const r = await o.ctx.request.get(`${base()}api/v1/proxy/settings?solution=${o.guid}`, {
        headers: { Authorization: `Bearer ${o.token}` },
      });
      expect(r.ok()).toBe(true);
      return (await r.json()) as { default: string; rev: number };
    };
    expect(await settings()).toMatchObject({ default: 'memory', rev: 1 });
    // «Сжатие по лимиту» — следующее сохранение, ревизия выбора увеличивается
    await limit.check();
    const putLimit = up.waitForRequest(
      (r) => r.method() === 'PUT' && new URL(r.url()).pathname.endsWith(`/solutions/${o.guid}/proxy`),
    );
    await save.click();
    const bodyLimit = JSON.parse((await putLimit).postData() ?? '{}') as Record<string, unknown>;
    expect(bodyLimit).toEqual({ default: 'limit', agents: {}, limit_tokens: {} });
    await expect(save).toBeDisabled();
    expect(await settings()).toMatchObject({ default: 'limit', rev: 2 });
    // выбор общий для решения: одобренный участник ro читает ту же настройку и ревизию
    const member = await callMember(page, uctx.request, o.guid);
    const shared = await uctx.request.get(`${base()}api/v1/proxy/settings?solution=${o.guid}`, {
      headers: { Authorization: `Bearer ${member}` },
    });
    expect(shared.status(), await shared.text()).toBe(200);
    expect(await shared.json()).toMatchObject({ default: 'limit', rev: 2 });
    // после перезагрузки — выбранный режим и действующие значения на месте
    await up.reload();
    await up.locator(`tr[data-solution="${o.guid}"]`).getByRole('button', { name: 'Контекст агентов' }).click();
    await expect(up.getByRole('radio', { name: /Сжатие по лимиту токенов/ })).toBeChecked();
    await expect(up.getByTestId('proxy-effective')).toHaveText([
      'Сжатие по лимиту токенов',
      'Сжатие по лимиту токенов',
      'Сжатие по лимиту токенов',
    ]);
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    await uctx.close();
  }
});

test('agent_setup_proxy_section', async ({ page }) => {
  const problems = watch(page);
  await page.goto(`${base()}#/agent-setup`);
  await expect(page.getByRole('heading', { level: 2, name: 'Подключение агента' })).toBeVisible();
  const sec = page.getByRole('region', { name: 'Посредник памяти', exact: true });
  await expect(sec).toBeVisible();
  const steps = sec.getByTestId('setup-proxy');
  await expect(steps).toContainText('zam proxy enable');
  // пробел между командой и строкой об умолчании сервера (рецензия, B1)
  await expect(steps).toContainText('zam init --proxy on. Без');
  await expect(steps).toContainText('zam proxy disable');
  // умолчание сервера для `zam init` без `--proxy` — из `/agent-setup` (по умолчанию «не включать»)
  await expect(steps).toContainText('сейчас посредник не включается');
  await expect(sec.getByRole('link', { name: 'Решения → Контекст агентов' })).toHaveAttribute('href', '#/admin/solutions');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('sessions_model_usage', async ({ page, playwright }) => {
  const problems = watch(page);
  const rc = await playwright.request.newContext({ baseURL: base() });
  const id = `e2e-proxy-steps-${Date.now().toString(36)}`;
  const step = (seq: number) => ({
    seq,
    agent: 'codex',
    class: 'main',
    sub_id: null,
    turn_key: null,
    mode: 'normal',
    model: 'e2e-model',
    started_at: new Date(Date.now() - (201 - seq) * 1000).toISOString(),
    ms: 1200,
    status: 200,
    partial: false,
    prompt: 'Запрос E2E',
    calls: [],
    answer: 'Ответ E2E',
    history_reset: false,
    usage: { input_fresh: 1234, cache_read: 3_400_000, cache_write_5m: 100, cache_write_1h: 0, output: 300, reasoning: 0 },
    quota: {},
  });
  try {
    // шаги пишет посредник токеном агента: сессии нет — она регистрируется; предел пачки — 64
    for (let first = 1; first <= 201; first += 64) {
      const steps = Array.from({ length: Math.min(64, 202 - first) }, (_, i) => step(first + i));
      const r = await rc.post(`api/v1/sessions/${id}/steps`, {
        headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` },
        data: { agent: 'codex', steps },
      });
      expect(r.status(), await r.text()).toBe(200);
    }
    const receipt = await rc.post(`api/v1/sessions/${id}/context/receipts`, {
      headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` },
      data: {
        receipt: 'a'.repeat(64), phase: 'included', attempt: 1, epoch: 7, gaps: 1, elapsed_ms: 9,
        cost: {
          estimated: false, required: 100, optional: 0, wrapper: 20, total: 120, cap: 90,
          duplicates: 2, omitted: 3, required_overflow: true,
        },
      },
    });
    expect(receipt.status(), await receipt.text()).toBe(200);
  } finally {
    await rc.dispose();
  }

  // список: за 7 дней по агентам (шаги вне проекта — тоже)
  await page.goto(`${base()}#/sessions`);
  const week = page.getByRole('region', { name: 'Расход моделей за 7 дней' });
  await expect(week.getByRole('table', { name: 'Расход моделей по агентам' }).locator('tr[data-agent="codex"]')).toContainText('Codex');
  // карточка: первая страница из 64, но итог сразу по всем 201 шагам
  await page.goto(`${base()}#/sessions/${id}`);
  const card = page.getByRole('region', { name: `Сессия ${id}` });
  const snapshot = card.getByRole('region', { name: 'Снимок сессии' });
  await expect(snapshot).toContainText('из шагов посредника');
  const receipt = card.getByRole('region', { name: 'Последняя квитанция контекста' });
  await expect(receipt).toContainText('передано модели');
  await expect(receipt).toContainText('Память 120 байт');
  await expect(receipt).toContainText('Обязательная часть превысила бюджет');
  const usage = card.getByRole('region', { name: 'Расход модели', exact: true });
  const table = usage.getByRole('table', { name: 'Расход модели по шагам' });
  const row = table.locator('tr[data-step="1"]');
  await expect(row).toContainText('основной');
  await expect(row).toContainText('e2e-model');
  await expect(row).toContainText('1,2 тыс.');
  await expect(row).toContainText('3,4 млн');
  await expect(table.locator('tbody tr')).toHaveCount(64);
  await expect(usage.locator('tfoot')).toContainText('Итого: шагов 201');
  await expect(usage).not.toContainText('загружены не все');
  const footer = await usage.locator('tfoot').textContent();
  for (const count of [128, 192, 201]) {
    await usage.getByRole('button', { name: 'Ещё шаги' }).click();
    await expect(table.locator('tbody tr')).toHaveCount(count);
  }
  await expect(table.locator('tr[data-step="201"]')).toBeVisible();
  await expect(usage.locator('tfoot')).toHaveText(footer ?? '');
  await expect(usage.getByRole('button', { name: 'Ещё шаги' })).toHaveCount(0);
  const saved = await playwright.request.newContext({ baseURL: base() });
  try {
    const response = await saved.post(`api/v1/sessions/${id}/context/receipts`, {
      headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` },
      data: {
        receipt: 'b'.repeat(64), phase: 'preserved', attempt: 1, epoch: 8, gaps: 0, elapsed_ms: 2,
        cost: {
          estimated: true, required: 0, optional: 0, wrapper: 0, total: 0, cap: 16384,
          duplicates: 2, omitted: 0, required_overflow: false,
        },
      },
    });
    expect(response.status(), await response.text()).toBe(200);
  } finally {
    await saved.dispose();
  }
  await page.reload();
  await expect(receipt).toContainText('история без вставки');
  await expect(receipt).toContainText('Память 0 байт');
  await expect(receipt).not.toContainText('превысила бюджет');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('proxy_hidden_without_feature', async ({ page }) => {
  // старый сервер: ни кнопки, ни флажка, ни раздела, ни расхода — и ни одного запроса посредника
  const proxyCalls: string[] = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (/\/api\/v1\/(proxy\/settings|usage\/models|solutions\/[^/]+\/proxy|sessions\/[^/]+\/(steps|usage|context\/receipts))$/.test(p)) proxyCalls.push(p);
  });
  await withoutFeature(page);
  // признаки сервера пришли — иначе отсутствие кнопки ничего не доказывает. Запросов `/health` на
  // странице два: версия в шапке (`Shell`) и признаки (`features.svelte.ts`) — ждать оба ответа
  // целиком, а не первый из них; сбой загрузки или ответ не 2xx — признаков нет, проверка пустая
  const health: Promise<string | null>[] = [];
  const onHealth = (r: import('@playwright/test').Response) => {
    if (new URL(r.url()).pathname.endsWith('/api/v1/health'))
      health.push(r.finished().then((e) => (e ? e.message : r.ok() ? null : `HTTP ${r.status()}`)));
  };
  page.on('response', onHealth);
  try {
    await page.goto(`${base()}#/admin/solutions`);
    await expect.poll(() => health.length).toBeGreaterThanOrEqual(2);
    expect((await Promise.all(health)).filter((e) => e !== null)).toEqual([]);
  } finally {
    page.off('response', onHealth);
  }
  await expect(page.getByRole('heading', { level: 2, name: 'Решения' })).toBeVisible();
  await expect(page.locator('tr[data-solution]').first()).toBeVisible();
  await expect(page.getByRole('button', { name: 'Контекст агентов' })).toHaveCount(0);
  // «Настройки» и «Подключение агента» спрашивают признаки своим `/health`: опора — элемент того же
  // ответа, что и блок посредника (на сервере e2e признак есть), а не от признаков не зависящий
  await page.goto(`${base()}#/admin/settings`);
  await expect(page.getByRole('checkbox', { name: /Агенты могут писать в Rules/ })).toBeVisible();
  // `preprocess_server_default` — `preServerOk`, тем же ответом, что `proxyOk`
  await expect(page.getByRole('checkbox', { name: /Справка локальной модели у пользователей по умолчанию/ })).toBeVisible();
  await expect(page.getByRole('checkbox', { name: /Посредник памяти/ })).toHaveCount(0);
  await page.goto(`${base()}#/agent-setup`);
  await expect(page.getByRole('heading', { level: 2, name: 'Подключение агента' })).toBeVisible();
  await expect(page.getByRole('heading', { level: 2, name: 'Справка локальной модели' })).toBeVisible();
  // `agent_setup_migrate` — `migrateOk`, тем же ответом, что `proxyOk`
  await expect(page.getByLabel('Подключить с переносом данных')).toBeEnabled();
  await expect(page.getByRole('region', { name: 'Посредник памяти', exact: true })).toHaveCount(0);
  await page.goto(`${base()}#/sessions`);
  await expect(page.getByRole('region', { name: 'Без сессии' })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Расход моделей за 7 дней' })).toHaveCount(0);
  expect(proxyCalls).toEqual([]);
});
