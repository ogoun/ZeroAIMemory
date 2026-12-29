// Вход пользователя в WebUI (§11.4, §15.1; задача 12 M4): пароль задаёт администратор,
// при первом входе — обязательная смена; у пользователя нет разделов администратора; он
// создаёт insight с пустым certainty (замена записи) и меняет статус без причины (человек);
// свои токены — в «Аккаунте». Вход пользователя — один (лимит 5 в минуту на IP).
// Лимит общий у входа и смены пароля, соседние спеки в ту же минуту его выбирают: при 429 спека
// ждёт `Retry-After` и повторяет отправку один раз (флейк M5.6, задача 15b M6; лимит не меняется).
import { expect, test, type APIRequestContext, type BrowserContext, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { loginChangingPassword, postLimited } from './login';
import { sectionNames } from './nav';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const screens = fileURLToPath(new URL('../../.tmp/e2e/screens/', import.meta.url));

const FIRST = 'e2e-first-pass-1';
const MINE = 'e2e-my-own-pass-2';

/** Пути под общим лимитом входа: 429 на них — повод для одного повтора ({@link submitRetry429}). */
const LIMITED = ['/api/v1/auth/login', '/api/v1/auth/password'];

/**
 * Отправка формы `submit` с ответом POST на `path`: при 429 — ждать `Retry-After` (секунды) и
 * отправить ещё раз, один; повтор 429 — ошибка. Лимит входа сервера не трогается.
 */
async function submitRetry429(page: Page, path: string, submit: () => Promise<void>): Promise<void> {
  const answer = () =>
    page.waitForResponse((r) => r.request().method() === 'POST' && new URL(r.url()).pathname.endsWith(path));
  const first = answer();
  await submit();
  const r = await first;
  if (r.status() !== 429) return;
  const wait = Number(r.headers()['retry-after'] ?? '60');
  expect(wait, 'Retry-After').toBeGreaterThan(0);
  await page.waitForTimeout(wait * 1000 + 500);
  const again = answer();
  await submit();
  expect((await again).status(), `${path}: 429 и после Retry-After`).not.toBe(429);
}

/** Ошибки страницы и неожиданные отказы HTTP; `allow(status, method, path)` — ожидаемые
 * сценарием. */
function watch(page: Page, allow: (status: number, method: string, path: string) => boolean = () => false): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected =
      (r.status() === 401 && path.endsWith('/api/v1/auth/me')) ||
      // 429 входа повторяет submitRetry429 (повтор с 429 — ошибка там)
      (r.status() === 429 && LIMITED.some((p) => path.endsWith(p))) ||
      (r.status() === 404 && path.endsWith('/favicon.ico')) ||
      allow(r.status(), r.request().method(), path);
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

/** Администратор по сохранённой cookie-сессии (CSRF — из /auth/me). */
async function adminApi(rc: APIRequestContext) {
  const me = await rc.get(`${base()}api/v1/auth/me`);
  expect(me.ok()).toBe(true);
  const { csrf } = (await me.json()) as { csrf: string };
  return async <T>(method: string, path: string, data?: unknown): Promise<T> => {
    const r = await rc.fetch(`${base()}api/v1/${path}`, { method, headers: { 'X-CSRF-Token': csrf }, data });
    if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
    return (r.status() === 204 ? undefined : await r.json()) as T;
  };
}

test('пользователь: вход, обязательная смена пароля, свои разделы, insight и токены', async ({ page, playwright }) => {
  // до двух ожиданий `Retry-After` (не больше минуты каждое) сверх обычного срока
  test.setTimeout(180_000);
  const problems = watch(page);
  const rc = await playwright.request.newContext({ storageState: ADMIN_STATE });
  const admin = await adminApi(rc);
  const name = `e2e-human-${Date.now()}`;
  const created = await admin<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const uid = created.user.id;
  const user = await admin<{ has_password: boolean; must_change_password: boolean }>(
    'POST',
    `admin/users/${uid}/password`,
    { password: FIRST },
  );
  expect(user).toMatchObject({ has_password: true, must_change_password: true });
  // запись агента пользователя: её человек заменит новой без certainty
  const tok = { Authorization: `Bearer ${created.token.plaintext}` };
  const seeded = await rc.post(`${base()}api/v1/spaces/knowledge/entries`, {
    headers: tok,
    data: {
      kind: 'insight',
      title: 'Вывод агента пользователя',
      body: 'Агент заметил закономерность.',
      certainty: 'hypothesis',
      data: { kind: 'discovery' },
      force: true,
    },
  });
  expect(seeded.status()).toBe(201);

  // вход: тот же экран, что у администратора; логин без учёта регистра
  await page.goto(base());
  await page.getByLabel('Логин').fill(name.toUpperCase());
  await page.getByLabel('Пароль').fill(FIRST);
  await submitRetry429(page, '/api/v1/auth/login', () => page.getByRole('button', { name: 'Войти' }).click());

  // обязательная смена пароля: другие разделы недоступны
  await expect(page.getByRole('heading', { name: 'Смена пароля' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Дерево заметок' })).toHaveCount(0);
  const pw = page.getByRole('form', { name: 'Смена пароля' });
  await pw.getByLabel('Текущий пароль').fill(FIRST);
  await pw.getByLabel('Новый пароль', { exact: true }).fill('short');
  await expect(pw.getByRole('alert')).toHaveText('Новый пароль — не короче 10 символов.');
  await pw.getByLabel('Новый пароль', { exact: true }).fill(MINE);
  await pw.getByLabel('Повтор нового пароля').fill(MINE);
  await page.screenshot({ path: `${screens}user-forced-password.png`, fullPage: true });
  await submitRetry429(page, '/api/v1/auth/password', () => pw.getByRole('button', { name: 'Сменить пароль' }).click());

  // оболочка пользователя: своя память, без разделов администратора
  const tree = page.getByRole('navigation', { name: 'Дерево заметок' });
  await expect(tree).toBeVisible();
  await expect(tree).toContainText('Моя память');
  await expect(tree).toContainText(name);
  // M7.3 (§6.9): «Проверка» и «Кандидаты» (с M7.5 — «Предложения», §8.8 п. 1) — у пользователя тоже
  // (своя память); что не поместилось в шапку — в меню «Ещё» (ревью r1 задачи 8, I2): имена —
  // полосы и меню по порядку
  const team = (await (await page.request.get(`${base()}api/v1/team`)).json()) as { enabled: boolean; role: string; name: string };
  const sections = ['Заметки', 'Мои решения', 'Аккаунт', 'Подключение агента', 'Локальные модели', 'Кэш выжимок', 'Сессии', 'Проверка', 'Предложения'];
  if (team.enabled && team.role !== 'none') sections.splice(1, 0, team.name);
  await expect.poll(() => sectionNames(page)).toEqual(sections);
  const nav = page.getByRole('navigation', { name: 'Разделы' });
  await expect(page.getByRole('link', { name: 'Администрирование' })).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Индекс' })).toHaveCount(0);
  // прямой адрес раздела администратора — возврат к своим заметкам
  await page.goto(`${base()}#/admin`);
  await expect(page).toHaveURL(new RegExp(`#/u/${uid}$`));
  await expect(page.getByRole('heading', { name: 'Пользователи' })).toHaveCount(0);

  // Insights своей Knowledge: замена записи новой с пустым certainty
  await page.goto(`${base()}#/u/${uid}/s/knowledge/j/insights`);
  const table = page.getByRole('table', { name: 'Insights' });
  await table.getByRole('button', { name: 'Вывод агента пользователя' }).click();
  const card = page.getByRole('article', { name: 'Карточка insight' });
  await card.getByRole('button', { name: 'Заменить' }).click();
  // формы карточки — окна (M7.3, §6.14 правило Б)
  const form = page.getByRole('dialog', { name: 'Заменить запись' });
  await expect(form.getByLabel('Надёжность новой записи')).toHaveValue('');
  await form.getByLabel('Заголовок').fill('Вывод человека');
  await form.getByRole('button', { name: 'Заменить' }).click();
  await expect(card.getByRole('heading', { name: 'Вывод человека' })).toBeVisible();
  await expect(card.locator('header [data-certainty]')).toHaveCount(0);

  // смена статуса без причины: человеку причина и доказательство необязательны
  await card.getByRole('button', { name: 'Сменить статус надёжности' }).click();
  const cf = page.getByRole('dialog', { name: 'Статус надёжности' });
  await cf.getByLabel('theorem').check();
  await cf.getByRole('button', { name: 'Сохранить' }).click();
  await expect(card.getByRole('status')).toHaveText('Статус надёжности изменён.');
  await expect(card.locator('header [data-certainty="theorem"]')).toBeVisible();

  // сервер записал человека-автора (сессия пользователя) без причины
  const list = await rc.get(`${base()}api/v1/spaces/knowledge/entries?kind=insight`, { headers: tok });
  const items = ((await list.json()) as { items: { title: string; certainty: string | null; author: { kind: string; user_id: string } }[] }).items;
  const mine = items.find((e) => e.title === 'Вывод человека');
  expect(mine).toMatchObject({ certainty: 'theorem', author: { kind: 'human', user_id: uid } });

  // «Аккаунт»: свой токен — выпуск и отзыв
  await nav.getByRole('link', { name: 'Аккаунт' }).click();
  await expect(page.getByRole('heading', { name: 'Мои токены' })).toBeVisible();
  await page.getByLabel('Название токена').fill('e2e-laptop');
  await page.getByLabel('Режим доступа').selectOption('ro');
  await page.getByRole('button', { name: 'Выпустить токен' }).click();
  // новый токен — сразу «Подключение агента» с окном токена (§15.5)
  await expect(page).toHaveURL(/#\/agent-setup$/);
  const dialog = page.getByRole('dialog');
  const plain = await dialog.getByLabel('Токен').inputValue();
  expect(plain).toMatch(/^zam_[0-9A-Za-z]{40}$/);
  await dialog.getByRole('button', { name: 'Закрыть' }).click();
  await expect(page.getByRole('region', { name: /zam init — Linux/ })).toContainText(plain);
  await nav.getByRole('link', { name: 'Аккаунт' }).click();
  const row = page.locator('tr[data-token="e2e-laptop"]');
  await expect(row).toContainText('ro');
  const ok = await rc.get(`${base()}api/v1/spaces`, { headers: { Authorization: `Bearer ${plain}` } });
  expect(ok.status()).toBe(200);
  // отзыв — с подтверждением (M7.3, §6.14 правило Д)
  await row.getByRole('button', { name: 'Отозвать' }).click();
  await page.getByRole('dialog', { name: 'Отозвать токен?' }).getByRole('button', { name: 'Отозвать', exact: true }).click();
  await expect(row).toContainText('отозван');
  await page.screenshot({ path: `${screens}user-account.png`, fullPage: true });

  // «Мои решения» открываются (решений пока нет)
  await nav.getByRole('link', { name: 'Мои решения' }).click();
  await expect(page.getByRole('heading', { level: 2, name: 'Мои решения' })).toBeVisible();

  await page.getByRole('button', { name: 'Выйти' }).click();
  await expect(page.getByRole('button', { name: 'Войти' })).toBeVisible();
  await rc.dispose();
  expect(problems, problems.join('\n')).toEqual([]);
});

// ---------- M8.10 §17.6б: сессии WebUI — смена входа в другой вкладке, старт, истечение ----------

const EXPIRED = 'Сессия истекла (вход действует 7 суток без работы) — войдите снова, набранное сохранится';
const LOGGED_OUT = 'Вход закрыт в другой вкладке — войдите снова';

/**
 * Пользователь с паролем `MINE` (обязательная смена — по API) и его решение. Cookie сессии — в
 * контексте `ctx`: её делят все страницы контекста, как вкладки одного браузера. Возвращает имя,
 * id и адрес журнала задач решения.
 */
async function readyUser(rc: APIRequestContext, ctx: BrowserContext): Promise<{ name: string; uid: string; tasks: string }> {
  const admin = await adminApi(rc);
  const name = `e2e-tabs-${Date.now()}`;
  const created = await admin<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const uid = created.user.id;
  await admin('POST', `admin/users/${uid}/password`, { password: FIRST });
  await loginChangingPassword(ctx.request, base(), name, FIRST, MINE);
  const guid = randomUUID();
  const sol = await fetch(`${base()}api/v1/solutions`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${created.token.plaintext}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ agent_solution_id: guid, name: `Сессии E2E: ${name}` }),
  });
  expect(sol.ok, `решение пользователя: HTTP ${sol.status}`).toBe(true);
  return { name, uid, tasks: `${base()}#/u/${uid}/s/${guid}/j/tasks` };
}

test('корзина проектов: владелец убирает из дерева и восстанавливает на телефоне', async ({ browser, playwright }) => {
  test.setTimeout(180_000);
  const rc = await playwright.request.newContext({ storageState: ADMIN_STATE });
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  ctx.setDefaultTimeout(12_000);
  try {
    const u = await readyUser(rc, ctx);
    const name = `Сессии E2E: ${u.name}`;
    const page = await ctx.newPage();
    await page.goto(u.tasks);
    const actions = page.getByRole('button', { name: 'Действия: ' + name, exact: true });
    await expect(page.getByRole('button', { name: 'Новая задача' })).toBeVisible();
    const expand = page.getByRole('button', { name: 'Развернуть Solutions', exact: true });
    if (await expand.isVisible()) await expand.click();
    await actions.click();
    await page.getByRole('menuitem', { name: 'Удалить проект…' }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('textbox').fill('другой проект');
    const submit = dialog.getByRole('button', { name: 'Переместить в корзину' });
    await submit.click();
    await expect(dialog).toContainText('Название проекта не совпадает');
    await dialog.getByRole('textbox').fill(name);
    await submit.click();
    await expect(dialog).toBeHidden();
    await expect(actions).toHaveCount(0);
    await expect(page.getByRole('heading', { name: 'Мои решения' })).toBeVisible();
    await page.setViewportSize({ width: 360, height: 780 });
    await page.reload();
    const bin = page.locator('.project-bin');
    await expect(bin.locator('summary')).toContainText('(1)');
    await bin.locator('summary').click();
    await expect(bin).toContainText(name);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360);
    await bin.getByRole('button', { name: 'Восстановить' }).click();
    await dialog.getByRole('button', { name: 'Восстановить' }).click();
    await expect(bin.locator('summary')).toContainText('(0)');
    await page.goto(u.tasks);
    await expect(page.getByRole('button', { name: 'Новая задача' })).toBeVisible();
  } finally {
    await ctx.close();
    await rc.dispose();
  }
});

/** Ответ POST записи журнала со статусом `status`. */
const entryPost = (page: Page, status: number) =>
  page.waitForResponse(
    (r) => r.request().method() === 'POST' && r.status() === status && new URL(r.url()).pathname.endsWith('/entries'),
  );

test('две вкладки: запись после повторного входа в другой вкладке, экран входа по выходу', async ({ browser, playwright }) => {
  // до трёх ожиданий `Retry-After` лимита входа сверх обычного срока
  test.setTimeout(240_000);
  const rc = await playwright.request.newContext({ storageState: ADMIN_STATE });
  const ctx = await browser.newContext();
  const u = await readyUser(rc, ctx);
  const a = await ctx.newPage();
  const b = await ctx.newPage();
  // первая вкладка: чтения без сессии (выход во второй) — 401, устаревший CSRF записи — 403
  const problemsA = watch(
    a,
    (s, m, path) => (s === 401 && m === 'GET') || (s === 403 && m === 'POST' && path.endsWith('/entries')),
  );
  const problemsB = watch(b);
  await a.goto(u.tasks);
  await expect(a.getByRole('button', { name: 'Новая задача' })).toBeVisible();
  await b.goto(base());
  await expect(b.getByRole('navigation', { name: 'Дерево заметок' })).toBeVisible();
  const relogin = a.getByRole('dialog', { name: 'Вход в ZeroAIMemory' });

  // выход во второй вкладке: первая узнаёт по каналу `zam-session` — экран входа, как при явном
  // выходе: оболочки с данными на экране нет, окна входа поверх неё тоже
  await b.getByRole('button', { name: 'Выйти' }).click();
  await expect(b.getByRole('button', { name: 'Войти' })).toBeVisible();
  await expect(a.getByRole('button', { name: 'Войти' })).toBeVisible();
  await expect(a.getByRole('status').filter({ hasText: LOGGED_OUT })).toBeVisible();
  await expect(a.getByRole('navigation', { name: 'Дерево заметок' })).toHaveCount(0);
  await expect(a.getByRole('button', { name: 'Новая задача' })).toHaveCount(0);
  await expect(relogin).toHaveCount(0);
  // вход во второй вкладке тем же пользователем: первая входит сама (cookie общая)
  await b.getByLabel('Логин').fill(u.name);
  await b.getByLabel('Пароль').fill(MINE);
  await submitRetry429(b, '/api/v1/auth/login', () => b.getByRole('button', { name: 'Войти' }).click());
  await expect(b.getByRole('navigation', { name: 'Дерево заметок' })).toBeVisible();
  await expect(a.getByRole('button', { name: 'Новая задача' })).toBeVisible();
  await expect(a.getByRole('button', { name: 'Войти' })).toHaveCount(0);

  // повторный вход мимо вкладок (запрос того же браузера, без сообщения канала): cookie сменилась,
  // CSRF обеих вкладок устарел
  const again = await postLimited(ctx.request, `${base()}api/v1/auth/login`, { data: { login: u.name, password: MINE } });
  expect(again.status()).toBe(200);
  // первая вкладка пишет: 403 `/problems/csrf` → `auth/me` → повтор с новым токеном — задача
  // создана
  await a.getByRole('button', { name: 'Новая задача' }).click();
  const form = a.getByRole('dialog', { name: 'Новая задача' });
  await form.getByLabel('Заголовок').fill('Задача после входа в другой вкладке');
  const stale = entryPost(a, 403);
  const created = entryPost(a, 201);
  await form.getByRole('button', { name: 'Добавить' }).click();
  expect(((await (await stale).json()) as { type: string }).type).toBe('/problems/csrf');
  await created;
  await expect(a.getByText('Задача добавлена.')).toBeVisible();
  await expect(a.getByText(/Недостаточно прав/)).toHaveCount(0);
  await expect(relogin).toHaveCount(0);
  await a.screenshot({ path: `${screens}session-two-tabs.png`, fullPage: true });

  await ctx.close();
  await rc.dispose();
  expect(problemsA, problemsA.join('\n')).toEqual([]);
  expect(problemsB, problemsB.join('\n')).toEqual([]);
});

test('старт при недоступном сервере: «Сервер недоступен — повтор…», а не экран входа', async ({ browser }) => {
  const ctx = await browser.newContext({ storageState: ADMIN_STATE });
  const page = await ctx.newPage();
  const problems = watch(page, (s, _m, path) => s === 503 && path.endsWith('/api/v1/auth/me'));
  // первый ответ `auth/me` — 503 (служба перезапускается), второй — нет соединения, дальше — сервер
  let n = 0;
  await page.route('**/api/v1/auth/me', (route) => {
    n++;
    if (n === 1)
      return route.fulfill({
        status: 503,
        contentType: 'application/problem+json',
        body: JSON.stringify({ type: 'about:blank', title: 'Service Unavailable', status: 503, detail: 'перезапуск' }),
      });
    if (n === 2) return route.abort('connectionrefused');
    return route.continue();
  });
  const signIns: string[] = [];
  page.on('request', (r) => {
    if (new URL(r.url()).pathname.includes('/api/v1/auth/log')) signIns.push(r.url());
  });
  await page.goto(base());
  await expect(page.getByText('Сервер недоступен — повтор…')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Войти' })).toHaveCount(0);
  // повторы через 1 и 2 с — оболочка по прежней cookie, без входа и выхода
  await expect(page.getByRole('navigation', { name: 'Дерево заметок' })).toBeVisible({ timeout: 15_000 });
  expect(n).toBeGreaterThanOrEqual(3);
  expect(signIns).toEqual([]);
  await ctx.close();
  expect(problems, problems.join('\n')).toEqual([]);
});

test('сессия кончилась при открытом окне «Новая задача»: вход поверх, набранное цело, задача создаётся', async ({ browser, playwright }) => {
  // до трёх ожиданий `Retry-After` лимита входа сверх обычного срока
  test.setTimeout(240_000);
  const rc = await playwright.request.newContext({ storageState: ADMIN_STATE });
  const admin = await adminApi(rc);
  const ctx = await browser.newContext();
  const u = await readyUser(rc, ctx);
  const page = await ctx.newPage();
  // 401 — сценарий: запись и опрос после конца сессии
  const problems = watch(page, (s) => s === 401);
  await page.goto(u.tasks);
  await page.getByRole('button', { name: 'Новая задача' }).click();
  const form = page.getByRole('dialog', { name: 'Новая задача' });
  await form.getByLabel('Заголовок').fill('Набрано до конца сессии');
  await form.getByLabel('Описание').fill('Длинное описание, которое жалко потерять.');
  // конец сессии без ожидания по часам: отключение пользователя закрывает его веб-сессии,
  // включение их не оживляет
  await admin('PATCH', `admin/users/${u.uid}`, { disabled: true });
  await admin('PATCH', `admin/users/${u.uid}`, { disabled: false });
  const relogin = page.getByRole('dialog', { name: 'Вход в ZeroAIMemory' });
  // «Добавить» (Enter в заголовке) — 401. Опрос баннера мог получить 401 раньше — тогда окно
  // входа уже поверх и Enter уходит в его пустое обязательное поле пароля (форма не уйдёт): ждём,
  // что раньше, — ответ 401 записи или окно входа (проигравшее ожидание гасится)
  if (!(await relogin.isVisible())) {
    const denied = entryPost(page, 401);
    const shown = relogin.waitFor({ state: 'visible' });
    denied.catch(() => {});
    shown.catch(() => {});
    await form.getByLabel('Заголовок').press('Enter');
    await Promise.race([denied, shown]);
  }
  await expect(relogin).toBeVisible();
  await expect(relogin).toContainText(EXPIRED);
  await expect(relogin.getByLabel('Логин')).toHaveValue(u.name);
  await expect(relogin.getByLabel('Пароль')).toBeFocused();
  await page.screenshot({ path: `${screens}session-expired-relogin.png`, fullPage: true });
  // окно входа не закрывают ни Esc, ни щелчок по фону — и «Новая задача» под ним остаётся
  await page.keyboard.press('Escape');
  await page.mouse.click(5, 5);
  await expect(relogin).toBeVisible();
  // нижнее окно может быть скрыто от дерева доступности, пока верхнее открыто, — ищем и скрытое
  await expect(page.getByRole('dialog', { name: 'Новая задача', includeHidden: true })).toHaveCount(1);
  await relogin.getByLabel('Пароль').fill(MINE);
  await submitRetry429(page, '/api/v1/auth/login', () => relogin.getByRole('button', { name: 'Войти' }).click());
  await expect(relogin).toHaveCount(0);
  // окно «Новая задача» и набранное — на месте; действие повторяется
  await expect(form.getByLabel('Заголовок')).toHaveValue('Набрано до конца сессии');
  await expect(form.getByLabel('Описание')).toHaveValue('Длинное описание, которое жалко потерять.');
  const created = entryPost(page, 201);
  await form.getByRole('button', { name: 'Добавить' }).click();
  const entry = (await (await created).json()) as { title: string; body: string };
  expect(entry).toMatchObject({ title: 'Набрано до конца сессии', body: 'Длинное описание, которое жалко потерять.' });
  await expect(page.getByText('Задача добавлена.')).toBeVisible();

  await ctx.close();
  await rc.dispose();
  expect(problems, problems.join('\n')).toEqual([]);
});
