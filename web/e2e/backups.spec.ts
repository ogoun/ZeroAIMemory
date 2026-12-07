// Копии сервера и журнал аудита в WebUI (M7.2, спецификация M7 §5.6): «Администрирование → Копии»
// (копия в процессе сервера, ход и итог, список, удаление с подтверждением), плашка
// `no_recent_backup` над страницами администратора и блок «Копии» на «Индексе» (у пользователя —
// нет), «Администрирование → Аудит» (лента по 100, «Показать ещё», фильтры по загруженному).
// Колонка «Кем» готовых копий — по описи (M8.10 §11 M7).
// Каталог копий сервера E2E — `<data>/backups`: сценарии начинают с пустого (готовые копии прежних
// прогонов удаляются через API) и оставляют его пустым.
import { expect, test, type APIRequestContext, type Browser, type Page } from '@playwright/test';
import { loginChangingPassword } from './login';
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

/** Адрес приложения (`#/…`), оболочка готова. */
async function open(page: Page, hash = ''): Promise<void> {
  await page.goto(`${base()}${hash}`);
  await expect(page.getByRole('button', { name: 'Поиск', exact: true })).toBeVisible();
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

type Call = Awaited<ReturnType<typeof adminApi>>;

interface BackupsResp {
  running: { started_at: string; by: string } | null;
  items: { name: string }[];
}

/** Каталог копий пуст: дождаться конца идущей копии и удалить готовые копии. */
async function clearCopies(call: Call): Promise<void> {
  await expect
    .poll(async () => (await call<BackupsResp>('GET', 'admin/backups')).running, { timeout: 120_000 })
    .toBeNull();
  for (const c of (await call<BackupsResp>('GET', 'admin/backups')).items) {
    await call('DELETE', `admin/backups/${encodeURIComponent(c.name)}`);
  }
}

/** Сессия пользователя WebUI (не администратора) после обязательной смены пароля; вход — с
 * повтором при 429 (`login.ts`: лимит входа общий у спек прогона). */
async function userState(browser: Browser) {
  const pass = ['e2e-backup-pass-1', 'e2e-backup-pass-2'];
  const ac = await browser.newContext({ storageState: ADMIN_STATE });
  const call = await adminApi(ac.request);
  const name = `e2e-backup-${Date.now()}`;
  const u = await call<{ user: { id: string } }>('POST', 'admin/users', { name });
  await call('POST', `admin/users/${u.user.id}/password`, { password: pass[0] });
  await ac.close();
  const uc = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  await loginChangingPassword(uc.request, base(), name, pass[0], pass[1]);
  const state = await uc.storageState();
  await uc.close();
  return state;
}

const subnav = (page: Page) => page.getByRole('navigation', { name: 'Администрирование' });

test('admin_no_recent_backup_banner', async ({ page, browser }) => {
  // копий нет (§5.6 п. 3): плашка «Копий нет» со ссылкой «Копии» над страницами администратора,
  // блок «Копии» на «Индексе», на самих «Копиях» — текстом страницы; у пользователя — ничего
  const user = await userState(browser);
  const problems = watch(page);
  await clearCopies(await adminApi(page.request));
  await open(page, '#/admin');
  const banner = page.getByTestId('backup-banner');
  await expect(banner).toContainText('Копий нет.');
  await expect(banner.getByRole('link', { name: 'Копии' })).toHaveAttribute('href', '#/admin/backups');
  for (const s of ['Решения', 'Настройки', 'Аудит']) {
    await subnav(page).getByRole('link', { name: s }).click();
    await expect(subnav(page).getByRole('link', { name: s })).toHaveAttribute('aria-current', 'page');
    await expect(page.getByTestId('backup-banner')).toContainText('Копий нет.');
  }
  // «Индекс»: блок «Копии» со ссылкой, плашки над страницей нет
  await page.getByRole('link', { name: 'Индекс', exact: true }).click();
  const block = page.getByTestId('index-backups');
  await expect(block).toContainText('Копий нет (no_recent_backup)');
  await expect(block).toContainText('последняя копия: нет');
  await expect(block).toContainText('автокопии: выключены');
  await expect(page.getByTestId('backup-banner')).toHaveCount(0);
  // ссылка плашки ведёт на «Копии»: предупреждение — текстом страницы, плашки нет
  await open(page, '#/admin');
  await page.getByTestId('backup-banner').getByRole('link', { name: 'Копии' }).click();
  await expect(page).toHaveURL(/#\/admin\/backups$/);
  await expect(page.getByRole('heading', { name: 'Копии', exact: true })).toBeVisible();
  await expect(page.getByText('Копий нет (no_recent_backup)')).toBeVisible();
  await expect(page.getByTestId('backup-banner')).toHaveCount(0);

  // пользователь: ни плашки, ни «Копий»; адрес администратора — его заметки
  const uctx = await browser.newContext({ storageState: user });
  const up = await uctx.newPage();
  const uproblems = watch(up);
  await open(up, '#/admin/backups');
  await expect(up).toHaveURL(/#\/u\/[0-9A-Za-z]+$/);
  await expect(up.getByTestId('backup-banner')).toHaveCount(0);
  await expect(up.getByRole('link', { name: 'Копии' })).toHaveCount(0);
  await open(up, '#/account');
  await expect(up.getByTestId('backup-banner')).toHaveCount(0);
  // API копий пользователю — 403
  const me = (await (await up.request.get(`${base()}api/v1/auth/me`)).json()) as { csrf: string };
  expect((await up.request.get(`${base()}api/v1/admin/backups`)).status()).toBe(403);
  expect((await up.request.post(`${base()}api/v1/admin/backups`, { headers: { 'X-CSRF-Token': me.csrf } })).status()).toBe(403);
  await uctx.close();
  expect(uproblems, uproblems.join('\n')).toEqual([]);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('admin_backups_run_list_delete', async ({ page }) => {
  // «Снять копию сейчас» (§5.6 п. 2): подтверждение → «идёт с ЧЧ:ММ» (опрос раз в 3 с) → итог
  // строкой отчёта; копия в списке; «Удалить» с подтверждением — копии нет; оба события — в аудите
  test.setTimeout(240_000);
  const problems = watch(page);
  const call = await adminApi(page.request);
  await clearCopies(call);
  await open(page, '#/admin/backups');
  await expect(page.getByRole('heading', { name: 'Копии', exact: true })).toBeVisible();
  await expect(page.getByTestId('backup-last')).toHaveText('копий нет');
  await expect(page.getByTestId('backup-schedule')).toHaveText('выключено');
  await expect(page.getByText('[backup] schedule = "daily"')).toBeVisible();
  await expect(page.getByText('Готовых копий в каталоге копий нет.')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Восстановление' })).toBeVisible();
  await expect(page.getByText('zam-server restore <каталог копии> --config <конфиг>')).toBeVisible();

  await page.getByRole('button', { name: 'Снять копию сейчас' }).click();
  const dlg = page.getByRole('dialog');
  await expect(dlg.getByRole('heading', { name: 'Снять копию сейчас' })).toBeVisible();
  // отмена — копия не начинается
  await dlg.getByRole('button', { name: 'Отмена' }).click();
  await expect(dlg).toBeHidden();
  await expect(page.getByTestId('backup-running')).toHaveCount(0);
  await page.getByRole('button', { name: 'Снять копию сейчас' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Снять копию', exact: true }).click();
  await expect(page.getByTestId('backup-running')).toContainText(/Копия идёт с \d\d:\d\d \(из WebUI\)/);
  await expect(page.getByRole('button', { name: 'Снять копию сейчас' })).toBeDisabled();
  const last = page.getByTestId('backup-last-run');
  await expect(last).toContainText(/Готово в \d\d:\d\d: копия \d{4}-\d\d-\d\d_\d{6}/, { timeout: 180_000 });
  await expect(last).toContainText(/баз \d+, блобов \d+ \(связано \d+, скопировано \d+\), [\d,]+ [КМГ]?Б/);
  const name = /копия (\d{4}-\d\d-\d\d_\d{6}(?:-\d+)?)/.exec(await last.innerText())![1];
  await expect(page.getByTestId('backup-running')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Снять копию сейчас' })).toBeEnabled();
  const row = page.locator(`tr[data-backup="${name}"]`);
  await expect(row).toBeVisible();
  // «Кем» — из описи копии (M8.10 §11 M7): сервер записал `by: "webui"`
  await expect(row.getByRole('cell').nth(1)).toHaveText('WebUI');
  await expect(row.getByRole('cell').nth(6)).toHaveText('нет');
  await expect(page.getByTestId('backup-last')).toContainText(/\((только что|\d+ мин назад)\)/);
  await expect(page.getByText(/no_recent_backup/)).toHaveCount(0);

  await row.getByRole('button', { name: `Удалить копию ${name}` }).click();
  const del = page.getByRole('dialog');
  await expect(del).toContainText(name);
  await del.getByRole('button', { name: 'Удалить', exact: true }).click();
  await expect(page.getByText(`Копия ${name} удалена.`)).toBeVisible();
  await expect(page.locator(`[data-backup="${name}"]`)).toHaveCount(0);
  await expect(page.getByTestId('backup-last')).toHaveText('копий нет');
  await expect(page.getByText('Копий нет (no_recent_backup)')).toBeVisible();

  const audit = await call<{ items: { action: string; target: string | null; details: Record<string, unknown> }[] }>(
    'GET',
    'admin/audit?limit=20',
  );
  const run = audit.items.find((r) => r.action === 'server.backup' && r.target === name);
  expect(run?.details).toMatchObject({ by: 'webui', ok: true, name });
  expect(audit.items.find((r) => r.action === 'server.backup.delete')?.details).toEqual({ name });
  expect(problems, problems.join('\n')).toEqual([]);
});

test('admin_backups_made_by_column', async ({ page }) => {
  // M8.10 §11 M7: «Готовые копии» — колонка «Кем» по полю `by` описи: страница «Копии»,
  // расписание, перед обновлением, `zam-server backup` из консоли; копия до 0.0.35-m8.10 (поля нет
  // или `null`) — «—»; на телефоне — строкой карточки. Копии — подменой ответа: снимать четыре
  // настоящие долго, запись `by` в опись проверяет `tests/backup.rs`
  // (`manifest_by_recorded_and_old_manifest_dash`), настоящую копию из WebUI — сценарий выше
  const problems = watch(page);
  const copy = (name: string, by?: string | null) => ({
    name,
    created_at: '2026-12-01T03:30:00Z',
    server_version: '0.0.35-m8.10',
    bytes: 4096,
    files: 3,
    dbs: 2,
    blobs: 0,
    drift: [],
    ...(by === undefined ? {} : { by }),
  });
  const items = [
    copy('2026-12-05_101500', 'webui'),
    copy('2026-12-04_033000', 'schedule'),
    copy('2026-12-03_120000', 'update'),
    copy('2026-12-02_090000', 'console'),
    copy('2026-12-01_033000', null),
    copy('2026-11-30_033000'),
  ];
  const want = ['WebUI', 'по расписанию', 'перед обновлением', 'из консоли', '—', '—'];
  await page.route(/\/api\/v1\/admin\/backups$/, async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const r = await route.fetch();
    const j = (await r.json()) as { items: unknown[] };
    j.items = items;
    await route.fulfill({ response: r, json: j });
  });
  await open(page, '#/admin/backups');
  await expect(page.locator('.backups-page thead th')).toHaveText([
    'Дата',
    'Кем',
    'Размер',
    'Баз',
    'Блобов',
    'Версия',
    'Расхождения',
    'Действия',
  ]);
  for (const [i, c] of items.entries()) {
    await expect(page.locator(`tr[data-backup="${c.name}"]`).getByRole('cell').nth(1)).toHaveText(want[i]);
  }
  // телефон: строки — карточками, «кем: …» — строкой карточки
  await page.setViewportSize({ width: 390, height: 844 });
  for (const [i, c] of items.entries()) {
    await expect(page.locator(`li[data-backup="${c.name}"]`)).toContainText(`кем: ${want[i]}`);
  }
  await expect(page.locator('tr[data-backup]')).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('admin_audit_feed', async ({ page }) => {
  // лента по 100 (§5.6 п. 4): выпуск токена — за первой сотней событий, виден после «Показать
  // ещё»; вход администратора (global-setup и прежние спеки) — на одной из следующих страниц;
  // фильтры по действию и пользователю — с M7.4 запросом к серверу (раньше — по загруженному,
  // решение 25 снято). Своего входа нет: лимит входа общий
  test.setTimeout(120_000);
  const problems = watch(page);
  const call = await adminApi(page.request);
  const name = `e2e-audit-${Date.now()}`;
  const u = await call<{ user: { id: string } }>('POST', 'admin/users', { name });
  // первый токен пользователя выпускается при создании, второй — здесь (`target` — id токена)
  const issued = await call<{ info: { id: string } }>('POST', `admin/users/${u.user.id}/tokens`, {
    name: 'e2e-audit-token',
    access: 'ro',
  });
  // 110 правок имени (событие `user_update` каждая) — выпуск токена уходит за первую сотню
  for (let i = 0; i < 110; i++) {
    await call('PATCH', `admin/users/${u.user.id}`, { name: i % 2 ? name : `${name}-x` });
  }
  await call('PATCH', `admin/users/${u.user.id}`, { name });

  await open(page, '#/admin/audit');
  await expect(page.getByRole('heading', { name: 'Аудит', exact: true })).toBeVisible();
  const rows = page.locator('tr[data-audit]');
  // M7.4 (§7.7 п. 3): строка числа — «Загружено: N» (фильтры — на сервере, «из загруженных» нет)
  const shown = page.getByTestId('audit-count');
  await expect(rows).toHaveCount(100);
  await expect(shown).toHaveText('Загружено: 100 — есть ещё');
  await expect(page.locator('tr[data-audit="token_issue"]').filter({ hasText: name })).toHaveCount(0);
  await page.getByRole('button', { name: 'Показать ещё' }).click();
  // вторая страница — до 100 событий (сколько их было до сценария, зависит от прогона)
  await expect.poll(() => rows.count()).toBeGreaterThan(100);
  const total = await rows.count();
  expect(total).toBeLessThanOrEqual(200);
  await expect(shown).toHaveText(new RegExp(`^Загружено: ${total}( — есть ещё)?$`));
  await expect(page.locator('tr[data-audit="token_issue"]').filter({ hasText: name })).toHaveCount(2);
  const token = page.locator('tr[data-audit="token_issue"]').filter({ hasText: issued.info.id });
  await expect(token).toHaveCount(1);
  await expect(token).toContainText(name);
  // вход администратора — «Показать ещё», пока не найдётся (лента новые первыми)
  const more = page.getByRole('button', { name: 'Показать ещё' });
  const logins = page.locator('tr[data-audit="admin_login"]');
  for (let i = 0; i < 50 && !(await logins.count()); i++) {
    await expect(more).toBeEnabled();
    const before = await rows.count();
    await more.click();
    await expect.poll(() => rows.count()).toBeGreaterThan(before);
  }
  await expect(logins.first()).toBeVisible();
  const loaded = await rows.count();
  // детали — свёрнуты, раскрываются
  const details = token.locator('details');
  await expect(details).not.toHaveAttribute('open', '');
  await details.locator('summary').click();
  await expect(details.locator('pre')).toContainText('"token"');

  expect(loaded).toBeGreaterThan(100);

  // фильтр по действию — запросом к серверу (M7.4 §7.7 п. 3, решение 25 снято): только выпуски
  // токенов, лента — с первой страницы
  const action = page.getByLabel('Действие');
  const userSel = page.getByRole('combobox', { name: /^Пользователь/ });
  await action.fill('token_issue');
  await action.press('Enter');
  await expect(shown).toHaveText(/^По фильтрам: \d+/);
  await expect(page.locator('tr[data-audit]:not([data-audit="token_issue"])')).toHaveCount(0);
  const issues = await rows.count();
  expect(issues).toBeGreaterThanOrEqual(2);
  // и по пользователю: выпуски токенов нового пользователя — при создании и явный
  await userSel.selectOption({ label: name });
  await expect(rows).toHaveCount(2);
  await action.fill('');
  await action.press('Enter');
  // все события пользователя: создание, выпуски токенов и правки имени — с первой страницы (100)
  await expect(rows).toHaveCount(100);
  await expect(page.locator('tr[data-audit]:not([data-audit="user_update"]):not([data-audit="token_issue"]):not([data-audit="user_create"])')).toHaveCount(0);
  // без фильтров — снова первая страница всех событий
  await userSel.selectOption('');
  await expect(rows).toHaveCount(100);
  await expect(shown).toHaveText('Загружено: 100 — есть ещё');
  expect(problems, problems.join('\n')).toEqual([]);
});
