// Обновление сервера в WebUI (M8.9 §7, §5.4): «Администрирование → Обновление» рядом с «Копии».
// Против настоящего сервера e2e (запущен из консоли, `ZAM_UPDATE__CHECK=false`, global-setup) —
// режим без кнопки с причиной и командой, «Проверить сейчас» с понятным отказом выключенной
// проверки (409) и таблица клиентов `zam` по машинам (`X-Zam-Client`/`X-Zam-Machine` запроса к
// `/health`). Состояния, которых настоящий сервер e2e дать не может (доступная версия, текст
// выпуска, подтверждение, ход задачи с опросом раз в 3 с, «сервер перезапускается…», сервер
// недоступен при открытии страницы, повисший опрос, подсказка после 20 мин недоступности (часы
// страницы — `page.clock`), итог с именем копии, отметки в меню и шапке, отказы 409 и 429), —
// подменой ответов `page.route` (`update-fixtures.ts`, решение контроллера задачи 7). Копия перед
// обновлением на «Копиях» — подписью «перед обновлением». M8.10 §11: уход со страницы
// останавливает опрос и многоточие ячеек клиентов (D64), сбой связи — по-русски (D62).
import { expect, test, type Page } from '@playwright/test';
import { sectionItem } from './nav';
import { ADMIN_STATE } from './session';
import { FIX_CURRENT, FIX_NEXT, FIX_NOTES, ago, fixJob, fixView, routeUpdate, type FixReply } from './update-fixtures';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');

test.use({ storageState: ADMIN_STATE });

/** Ошибки JS, CSP и неожиданные HTTP-ответы страницы; `allowed` — ожидаемые отказы сценария. */
function watch(page: Page, allowed: (path: string, status: number) => boolean = () => false): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected =
      (r.status() === 401 && path.endsWith('/api/v1/auth/me')) ||
      (r.status() === 404 && path.endsWith('/favicon.ico')) ||
      allowed(path, r.status());
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

/** Адрес приложения (`#/…`), оболочка готова. */
async function open(page: Page, hash = ''): Promise<void> {
  await page.goto(`${base()}${hash}`);
  await expect(page.getByRole('button', { name: 'Поиск', exact: true })).toBeVisible();
}

const subnav = (page: Page) => page.getByRole('navigation', { name: 'Администрирование' });

/** Отказ problem+json для `route.fulfill`. */
const problem = (status: number, type: string, detail: string, extra: Record<string, unknown> = {}) => ({
  status,
  contentType: 'application/problem+json',
  body: JSON.stringify({ type, title: 'E2E', status, detail, ...extra }),
});

test('update_console_mode_shows_reason', async ({ page }) => {
  // настоящий сервер: запущен из консоли — кнопки нет, причина и команда; проверка выпусков
  // выключена — «Проверить сейчас» показывает отказ сервера (409) словами; отметки в меню нет
  const problems = watch(page, (p, s) => s === 409 && p.endsWith('/api/v1/admin/update/check'));
  const health = (await (await page.request.get(`${base()}api/v1/health`)).json()) as { version: string };
  await open(page, '#/admin/backups');
  // пункт — рядом с «Копии»
  await expect(subnav(page).getByRole('link')).toHaveText([
    'Пользователи',
    'Решения',
    'Команда',
    'Настройки',
    'Внутренние работы',
    'Копии',
    'Обновление',
    'Аудит',
    'Очистка',
  ]);
  await expect(page.getByTestId('update-dot')).toHaveCount(0);
  await expect(page.getByTestId('admin-dot')).toHaveCount(0);
  await subnav(page).getByRole('link', { name: 'Обновление' }).click();
  await expect(page).toHaveURL(/#\/admin\/update$/);
  await expect(subnav(page).getByRole('link', { name: 'Обновление' })).toHaveAttribute('aria-current', 'page');
  await expect(page.getByRole('heading', { name: 'Обновление', exact: true })).toBeVisible();
  const server = page.getByTestId('update-server');
  await expect(server).toContainText(health.version);
  await expect(server).toContainText(/(windows|linux)-x64 · (cpu|gpu)/);
  await expect(page.getByTestId('update-mode')).toHaveText('не служба (консоль, NSSM и т. п.)');
  const reason = page.getByTestId('update-mode-reason');
  await expect(reason).toContainText('Обновление кнопкой недоступно');
  await expect(reason).toContainText('сервер запущен не службой');
  await expect(reason).toContainText('zam-server update apply --to');
  await expect(page.getByTestId('update-check')).toContainText('выключена');
  await expect(page.getByText('[update] check = true')).toBeVisible();
  await expect(page.getByRole('button', { name: /^Обновить до/ })).toHaveCount(0);
  await expect(page.getByTestId('update-available')).toHaveCount(0);
  await expect(page.getByTestId('update-job')).toHaveCount(0);

  await page.getByRole('button', { name: 'Проверить сейчас' }).click();
  const msg = page.getByTestId('update-check-msg');
  await expect(msg).toContainText('проверка выпусков выключена');
  await expect(msg).toContainText('включите её в конфигурации сервера');
  await expect(page.getByRole('button', { name: 'Проверить сейчас' })).toBeEnabled();
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_clients_table', async ({ page }) => {
  // реестр клиентов сервера (§6.1): машины, приславшие `X-Zam-Client`; старее сервера — «обновится
  // при старте сессии»; длинное имя — обрезано, полное — в подсказке; телефон — карточками
  const problems = watch(page);
  const stamp = Date.now().toString(36);
  const old = `e2e-old-${stamp}`;
  const fresh = `e2e-new-${stamp}`;
  const long = `e2e-long-${stamp}-${'x'.repeat(100)}`;
  const hit = async (machine: string, client: string) => {
    const r = await page.request.get(`${base()}api/v1/health`, { headers: { 'X-Zam-Client': client, 'X-Zam-Machine': machine } });
    expect(r.ok(), `health: HTTP ${r.status()}`).toBe(true);
  };
  await hit(old, 'zam/0.0.1-e2e (linux-x64)');
  await hit(fresh, 'zam/99.0.0 (windows-x64)');
  await hit(long, 'zam/0.0.1-e2e (linux-x64)');
  await open(page, '#/admin/update');
  await expect(page.getByRole('heading', { name: 'Клиенты zam' })).toBeVisible();
  const row = (m: string) => page.locator(`tr[data-client="${m}"]`);
  await expect(row(old).getByRole('cell')).toHaveText([old, '0.0.1-e2e', 'linux-x64', /обновится при старте сессии/]);
  await expect(row(fresh).getByRole('cell')).toHaveText([fresh, '99.0.0', 'windows-x64', /.+/]);
  await expect(row(fresh).getByRole('cell').nth(3)).not.toContainText('обновится');
  // время последнего запроса — как на «Копиях»: дата и время, давность
  await expect(row(old).getByRole('cell').nth(3)).toContainText(/\d\d\.\d\d\.\d{4}, \d\d:\d\d \((только что|\d+ мин назад)\)/);
  // длинное имя машины (чужое значение заголовка) — в своей ячейке, полное — в подсказке
  const name = row(long).getByRole('cell').first();
  await expect(name).toHaveAttribute('title', long);
  const [cell, table] = await Promise.all([name.boundingBox(), page.locator('.clients table').boundingBox()]);
  expect(cell!.width, 'ячейка имени не растягивает таблицу').toBeLessThan(table!.width / 2);
  // недавние первыми: последний запрос — первой строкой
  await expect(page.locator('tr[data-client]').first()).toHaveAttribute('data-client', long);

  await page.setViewportSize({ width: 390, height: 844 });
  const card = page.locator(`li[data-client="${old}"]`);
  await expect(card).toContainText('0.0.1-e2e · linux-x64');
  await expect(card).toContainText('обновится при старте сессии');
  await expect(page.locator('tr[data-client]')).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_available_shows_button_and_notes', async ({ page }) => {
  // доступная версия (§7): дата выпуска, архив, «Что нового» — свёрнутым текстом без разметки,
  // ссылка на выпуск; «Обновить до …» — подтверждение текстом §7, «Отмена» ничего не шлёт;
  // «Обновить» — `POST /admin/update/apply {version}`, ход задачи, опрос раз в 3 с
  const problems = watch(page);
  let view = fixView();
  await routeUpdate(page, () => view);
  const posts: unknown[] = [];
  await page.route(/\/api\/v1\/admin\/update\/apply$/, async (route) => {
    posts.push(route.request().postDataJSON());
    view = fixView({ job: fixJob('backup', { started_at: ago(0), updated_at: ago(0) }) });
    await route.fulfill({ status: 202, json: { job: view.job } });
  });
  await open(page, '#/admin/update');
  const rel = page.getByTestId('update-available');
  await expect(rel).toContainText(`Доступна ${FIX_NEXT} от 10.12.2026`);
  await expect(rel).toContainText(`архив ${view.available!.asset.name}, 100 МБ`);
  await expect(page.getByTestId('update-mode')).toHaveText('служба systemd zam-server');
  await expect(page.getByTestId('update-mode-reason')).toHaveCount(0);
  await expect(page.getByTestId('update-check')).toContainText(/^включена · .+, следующая .+/);

  const notes = rel.locator('details');
  await expect(notes).not.toHaveAttribute('open', '');
  await notes.locator('summary', { hasText: 'Что нового' }).click();
  const text = rel.getByTestId('update-notes');
  await expect(text).toBeVisible();
  expect(await text.textContent()).toBe(FIX_NOTES);
  await expect(text.locator('img, b, h2, strong')).toHaveCount(0);
  expect(await page.evaluate(() => (window as { __zamXss?: number }).__zamXss)).toBeUndefined();
  const link = rel.getByRole('link', { name: 'выпуск на GitHub' });
  await expect(link).toHaveAttribute('href', view.available!.html_url);
  await expect(link).toHaveAttribute('target', '_blank');
  await expect(link).toHaveAttribute('rel', 'noopener noreferrer');

  const btn = page.getByRole('button', { name: `Обновить до ${FIX_NEXT}` });
  await btn.click();
  const dlg = page.getByRole('dialog', { name: `Обновить сервер до ${FIX_NEXT}?` });
  await expect(dlg).toBeVisible();
  await expect(dlg).toContainText(
    'Сервер остановится на время обновления (обычно 1–3 мин, дольше — если обновляются базы). Перед этим — копия каталога данных',
  );
  // рискованное действие: фокус — на «Отмена»
  await expect(dlg.getByRole('button', { name: 'Отмена', exact: true })).toBeFocused();
  await dlg.getByRole('button', { name: 'Отмена', exact: true }).click();
  await expect(dlg).toBeHidden();
  expect(posts).toEqual([]);

  await btn.click();
  await dlg.getByRole('button', { name: 'Обновить', exact: true }).click();
  await expect(dlg).toBeHidden();
  expect(posts).toEqual([{ version: FIX_NEXT }]);
  const job = page.getByTestId('update-job');
  await expect(job).toContainText(`Обновление ${FIX_CURRENT} → ${FIX_NEXT}`);
  await expect(job).toContainText('снимается копия каталога данных');
  await expect(job.locator('[aria-current="step"]')).toHaveText('копия');
  await expect(btn).toBeDisabled();
  await expect(page.getByTestId('update-action')).toHaveText('Обновление запущено: его ход — ниже.');
  // опрос раз в 3 с: следующий шаг — без перезагрузки страницы
  view = fixView({ job: fixJob('requested', { message: '2026-12-10_120000' }) });
  await expect(job.locator('[aria-current="step"]')).toHaveText('загрузка', { timeout: 8_000 });
  await expect(job).toContainText('ждём помощника обновления');
  await expect(job).toContainText('копия перед обновлением: 2026-12-10_120000');
  view = fixView({ job: fixJob('verifying') });
  await expect(job.locator('[aria-current="step"]')).toHaveText('проверка', { timeout: 8_000 });
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_job_progress_restart_result', async ({ page }) => {
  // ход задачи (§7): шаги «копия → … → готово», текущий отмечен; сервер недоступен (сетевой сбой,
  // 503) — «сервер перезапускается…», опрос продолжается; вернулся новой версией — итог задачи,
  // «обновите страницу», опрос остановлен
  const problems = watch(page, (p, s) => s === 503 && p.endsWith('/api/v1/admin/update'));
  let reply: FixReply = fixView({ job: fixJob('installing') });
  const gets = await routeUpdate(page, () => reply);
  await open(page, '#/admin/update');
  const job = page.getByTestId('update-job');
  await expect(job.getByRole('listitem')).toHaveText(['копия', 'загрузка', 'проверка', 'остановка', 'установка', 'запуск', 'готово']);
  await expect(job.locator('[aria-current="step"]')).toHaveText('установка');
  await expect(job).toContainText('устанавливаются файлы новой версии');

  reply = 'abort';
  const restarting = page.getByTestId('update-restarting');
  await expect(restarting).toContainText('Сервер перезапускается…', { timeout: 8_000 });
  // недоступность во время задачи — не ошибка страницы
  await expect(page.locator('.update-page').getByRole('alert')).toHaveCount(0);
  reply = 503;
  const n = gets();
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  await expect(restarting).toBeVisible();

  reply = fixView({ current: FIX_NEXT, available: null, job: fixJob('done', { updated_at: ago(0), backup: '2026-12-10_120000-2' }) });
  const last = page.getByTestId('update-last');
  await expect(last).toContainText(`Последнее обновление: ${FIX_CURRENT} → ${FIX_NEXT}`, { timeout: 8_000 });
  await expect(last).toContainText('— готово');
  // имя копии перед обновлением — строкой итога (поле `backup` задачи)
  await expect(page.getByTestId('update-last-backup')).toHaveText('копия перед обновлением: 2026-12-10_120000-2');
  await expect(restarting).toHaveCount(0);
  await expect(job).toHaveCount(0);
  await expect(page.getByTestId('update-server')).toContainText(FIX_NEXT);
  const reload = page.getByTestId('update-reload');
  await expect(reload).toContainText(`Сервер обновлён до ${FIX_NEXT}`);
  await expect(reload.getByRole('button', { name: 'Обновить страницу' })).toBeVisible();
  await expect(page.getByTestId('update-available')).toHaveCount(0);
  await expect(page.getByText('Новой версии нет.')).toBeVisible();
  // итоговая задача — без опроса
  const done = gets();
  await page.waitForTimeout(4_000);
  expect(gets(), 'опрос после итога задачи').toBe(done);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_refusals_show_server_text', async ({ page }) => {
  // отказы словами сервера (решение контроллера): 429 частой проверки — «не чаще раза в минуту» с
  // `Retry-After`; 409 начала обновления — `detail` сервера строкой на странице; итог прошлой
  // задачи с откатом — причиной
  const problems = watch(
    page,
    (p, s) => (s === 409 && p.endsWith('/api/v1/admin/update/apply')) || (s === 429 && p.endsWith('/api/v1/admin/update/check')),
  );
  await routeUpdate(page, () => fixView({ job: fixJob('rolled_back', { error: 'новая версия не ответила за 120 с' }) }));
  await page.route(/\/api\/v1\/admin\/update\/check$/, (r) =>
    r.fulfill({
      ...problem(429, '/problems/rate-limited', 'проверка выпусков была меньше минуты назад: повторите позже'),
      headers: { 'Retry-After': '42' },
    }),
  );
  const detail = 'обновление уже идёт: загрузка с 12:00; зависшей задачу сочтут после 15:00';
  await page.route(/\/api\/v1\/admin\/update\/apply$/, (r) =>
    r.fulfill(problem(409, '/problems/update-running', detail, { job: fixJob('downloading') })),
  );
  await open(page, '#/admin/update');
  await expect(page.getByTestId('update-last')).toContainText('— откат: новая версия не ответила за 120 с');
  // копии перед обновлением не было — строки нет
  await expect(page.getByTestId('update-last-backup')).toHaveCount(0);

  await page.getByRole('button', { name: 'Проверить сейчас' }).click();
  await expect(page.getByTestId('update-check-msg')).toHaveText('Проверять выпуски можно не чаще раза в минуту: повторите через 42 с.');

  await page.getByRole('button', { name: `Обновить до ${FIX_NEXT}` }).click();
  const dlg = page.getByRole('dialog', { name: `Обновить сервер до ${FIX_NEXT}?` });
  await dlg.getByRole('button', { name: 'Обновить', exact: true }).click();
  await expect(dlg).toBeHidden();
  await expect(page.getByTestId('update-action')).toHaveText(detail);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_no_button_mode_with_release', async ({ page }) => {
  // служба systemd без помощника: версия и текст выпуска видны, кнопки нет — причина и команда;
  // выпуск без комплекта своей платформы — строкой
  const problems = watch(page);
  const reason = 'служба systemd без помощника обновления: выполните один раз sudo zam-server service install';
  await routeUpdate(page, () =>
    fixView({ mode: { kind: 'systemd', service: 'zam-server', can_apply: false, reason }, newer_without_asset: '0.1.0' }),
  );
  await open(page, '#/admin/update');
  await expect(page.getByTestId('update-available')).toContainText(`Доступна ${FIX_NEXT}`);
  await expect(page.getByRole('button', { name: /^Обновить до/ })).toHaveCount(0);
  await expect(page.getByTestId('update-mode-reason')).toContainText(reason);
  await expect(page.getByTestId('update-without-asset')).toHaveText(
    'Вышла 0.1.0, но комплекта для linux-x64 · cpu в выпуске нет: обновите вручную.',
  );
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_release_without_sums', async ({ page }) => {
  // M8.10 §11, D06: архив своей платформы в выпуске есть, SHA256SUMS нет — своя строка
  const problems = watch(page);
  await routeUpdate(page, () => fixView({ newer_without_asset: '0.1.0', newer_missing: 'no_sums' }));
  await open(page, '#/admin/update');
  await expect(page.getByTestId('update-without-asset')).toHaveText(
    'Вышла 0.1.0: в выпуске нет SHA256SUMS — обновление кнопкой невозможно.',
  );
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_menu_badge', async ({ page }) => {
  // отметка пункта «Обновление» (§7): оболочка спрашивает `GET /admin/update` один раз при
  // загрузке; проверка на странице без новой версии снимает отметку (общее состояние)
  const problems = watch(page);
  let view = fixView();
  await routeUpdate(page, () => view);
  await page.route(/\/api\/v1\/admin\/update\/check$/, (r) => r.fulfill({ json: view }));
  await open(page, '#/admin');
  const link = subnav(page).getByRole('link', { name: 'Обновление' });
  await expect(link.getByTestId('update-dot')).toBeVisible();
  await expect(link).toHaveAccessibleDescription(`доступна версия ${FIX_NEXT}`);
  // та же отметка — у раздела «Администрирование» шапки (описание — вне имени ссылки)
  const section = await sectionItem(page, 'Администрирование');
  await expect(section.getByTestId('admin-dot')).toBeVisible();
  await expect(section).toHaveAccessibleDescription(`доступна версия сервера ${FIX_NEXT}`);
  await link.click();
  await expect(page.getByTestId('update-available')).toBeVisible();
  view = fixView({ available: null });
  await page.getByRole('button', { name: 'Проверить сейчас' }).click();
  await expect(page.getByTestId('update-check-msg')).toHaveText('Проверено: новой версии нет.');
  await expect(page.getByTestId('update-dot')).toHaveCount(0);
  await expect(page.getByTestId('admin-dot')).toHaveCount(0);
  await expect(link).not.toHaveAttribute('aria-describedby');
  await expect(section).not.toHaveAttribute('aria-describedby');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_first_load_waits_and_hints', async ({ page }) => {
  // сервер недоступен уже при открытии страницы (сетевой сбой, 503) — «Сервер недоступен, жду…» и
  // опрос раз в 3 с, не ошибка; 20 мин без ответа — что проверить (часы страницы — `page.clock`),
  // опрос продолжается; ответил — обычный вид. Во время задачи то же: «Сервер перезапускается…» и
  // подсказка с журналом юнита помощника службы systemd. Прочие отказы — ошибкой, как раньше.
  const problems = watch(page, (p, s) => (s === 503 || s === 500) && p.endsWith('/api/v1/admin/update'));
  await page.clock.install();
  let reply: FixReply = 'abort';
  const gets = await routeUpdate(page, () => reply);
  await open(page, '#/admin/update');
  const waiting = page.getByTestId('update-restarting');
  await expect(waiting).toContainText('Сервер недоступен, жду…');
  await expect(page.locator('.update-page').getByRole('alert')).toHaveCount(0);
  await expect(page.getByTestId('update-stuck')).toHaveCount(0);
  reply = 503;
  const n = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  await expect(waiting).toContainText('Сервер недоступен, жду…');
  // 20 мин без ответа: режим ещё не известен — без journalctl
  await page.clock.fastForward('21:00');
  const stuck = page.getByTestId('update-stuck');
  await expect(stuck).toContainText(/Сервер не отвечает 2\d мин\. Проверьте службу: zam-server update status, журнал <data_dir>\/update\/update\.log\./);
  await expect(stuck).not.toContainText('journalctl');
  // подсказка — в живой области, которая была на странице до её появления
  const live = page.getByTestId('update-stuck-live');
  await expect(live).toHaveAttribute('aria-live', 'polite');
  await expect(live.getByTestId('update-stuck')).toHaveCount(1);
  // опрос продолжается и после подсказки
  const later = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(later);

  // ответил с идущей задачей — обычный вид; снова недоступен — «перезапускается…», подсказка — с
  // журналом юнита помощника
  reply = fixView({ job: fixJob('installing') });
  await page.clock.fastForward(3_100);
  await expect(page.getByTestId('update-job')).toBeVisible({ timeout: 8_000 });
  await expect(waiting).toHaveCount(0);
  await expect(stuck).toHaveCount(0);
  reply = 'abort';
  await page.clock.fastForward(3_100);
  await expect(waiting).toContainText('Сервер перезапускается…', { timeout: 8_000 });
  await page.clock.fastForward('20:30');
  await expect(stuck).toContainText('journalctl -u zam-server-update');

  // прочий отказ при открытии — ошибкой, без ожидания
  reply = 500;
  await page.goto(`${base()}#/admin/backups`);
  await page.goto(`${base()}#/admin/update`);
  await expect(page.locator('.update-page').getByRole('alert')).toContainText('Не удалось получить сведения об обновлении');
  await expect(waiting).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('update_hung_poll_counts_as_down', async ({ page }) => {
  // повисший опрос (сервер принял соединение и молчит, ревью T10 A-m10): срок запроса 15 с
  // (`UPDATE_REQUEST_MS`) прерывает его — «Сервер перезапускается…», момент сбоя (`downAt`)
  // обновляется каждым прерванным опросом, опрос продолжается; 20 мин таких опросов — подсказка
  const problems = watch(page);
  await page.clock.install();
  let reply: FixReply = fixView({ job: fixJob('installing') });
  const gets = await routeUpdate(page, () => reply);
  await open(page, '#/admin/update');
  await expect(page.getByTestId('update-job')).toBeVisible();
  const waiting = page.getByTestId('update-restarting');
  const stuck = page.getByTestId('update-stuck');
  reply = 'hang';
  let n = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  // запрос висит, срок не вышел — ещё не «перезапускается»
  await expect(waiting).toHaveCount(0);
  await page.clock.fastForward(15_000);
  await expect(waiting).toContainText('Сервер перезапускается…', { timeout: 8_000 });
  await expect(page.locator('.update-page').getByRole('alert')).toHaveCount(0);
  await expect(stuck).toHaveCount(0);
  // после прерванного опроса — следующий, через 3 с
  n = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  // 20 мин висящих опросов: срок очередного запроса выходит — момент сбоя новый, подсказка
  await page.clock.fastForward('20:30');
  await expect(stuck).toContainText(/Сервер не отвечает 2\d мин\./, { timeout: 8_000 });
  await expect(stuck).toContainText('journalctl -u zam-server-update');
  n = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  // сервер ответил — обычный вид
  reply = fixView({ job: fixJob('installing') });
  await page.clock.fastForward(15_000);
  await page.clock.fastForward(3_100);
  await expect(page.getByTestId('update-job')).toBeVisible({ timeout: 8_000 });
  await expect(waiting).toHaveCount(0);
  await expect(stuck).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('backups_by_update_label', async ({ page }) => {
  // копия перед обновлением (`by: "update"`, перенос ревью T3) — на «Копиях» понятной подписью
  const problems = watch(page);
  await page.route(/\/api\/v1\/admin\/backups$/, async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const r = await route.fetch();
    const j = (await r.json()) as Record<string, unknown>;
    j.running = { started_at: new Date().toISOString(), by: 'update' };
    await route.fulfill({ response: r, json: j });
  });
  await open(page, '#/admin/backups');
  await expect(page.getByTestId('backup-running')).toContainText(/Копия идёт с \d\d:\d\d \(перед обновлением\)/);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('leaving_page_stops_polling', async ({ page }) => {
  // M8.10 §11, D64: опрос `GET /admin/update` раз в 3 с идёт, пока задача не итоговая; уход со
  // страницы переходом по меню (без перезагрузки) его останавливает: ни таймер, ни возврат на
  // вкладку (`visibilitychange`) новых запросов не дают. Часы страницы — `page.clock`
  const problems = watch(page);
  await page.clock.install();
  const gets = await routeUpdate(page, () => fixView({ job: fixJob('installing') }));
  await open(page, '#/admin/update');
  const job = page.getByTestId('update-job');
  await expect(job).toBeVisible();
  // на странице опрос идёт: через 3 с — следующий запрос
  let n = gets();
  await page.clock.fastForward(3_100);
  await expect.poll(gets, { timeout: 8_000 }).toBeGreaterThan(n);
  await subnav(page).getByRole('link', { name: 'Копии' }).click();
  await expect(page).toHaveURL(/#\/admin\/backups$/);
  await expect(page.getByRole('heading', { name: 'Копии', exact: true })).toBeVisible();
  await expect(job).toHaveCount(0);
  // запрос, ушедший до перехода, успевает дойти до подмены: ждём затишья счётчика (за 300 мс
  // новых запросов нет), а не фиксированную паузу
  await expect
    .poll(async () => {
      const a = gets();
      await page.waitForTimeout(300);
      return gets() - a;
    })
    .toBe(0);
  n = gets();
  await page.clock.fastForward(10_000);
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await page.clock.fastForward(10_000);
  await page.waitForTimeout(1_000);
  expect(gets(), 'опрос после ухода со страницы').toBe(n);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('cell_ellipsis_has_title', async ({ page }) => {
  // M8.10 §11, D64: длинные имя машины, версия и платформа клиента (чужие значения заголовков)
  // обрезаются многоточием — текст шире ячейки (`scrollWidth > clientWidth`, `text-overflow:
  // ellipsis`), полное значение — в `title` ячейки; короткие — целиком
  const problems = watch(page);
  const long = (head: string) => `${head}-${'x'.repeat(120)}`;
  const cut = { machine: long('e2e-machine'), version: long('0.0.1-e2e'), platform: long('linux-x64'), last_seen: ago(1) };
  const short = { machine: 'e2e-short', version: FIX_CURRENT, platform: 'linux-x64', last_seen: ago(2) };
  await routeUpdate(page, () => fixView({ clients: [cut, short] }));
  await open(page, '#/admin/update');
  const cells = (machine: string) => page.locator(`tr[data-client="${machine}"]`).getByRole('cell');
  await expect(cells(cut.machine)).toHaveCount(4);
  for (const [i, v] of [cut.machine, cut.version, cut.platform].entries()) {
    const cell = cells(cut.machine).nth(i);
    await expect(cell).toHaveAttribute('title', v);
    const clip = cell.locator('.clip');
    await expect(clip).toHaveText(v);
    expect(await clip.evaluate((e) => getComputedStyle(e).textOverflow), v).toBe('ellipsis');
    expect(await clip.evaluate((e) => e.scrollWidth > e.clientWidth), `${v}: обрезано многоточием`).toBe(true);
  }
  for (const [i, v] of [short.machine, short.version, short.platform].entries()) {
    const cell = cells(short.machine).nth(i);
    await expect(cell).toHaveAttribute('title', v);
    expect(await cell.locator('.clip').evaluate((e) => e.scrollWidth > e.clientWidth), `${v}: целиком`).toBe(false);
  }
  expect(problems, problems.join('\n')).toEqual([]);
});

test('network_error_text_russian', async ({ page }) => {
  // M8.10 §11, D62 (e2e текстов): запрос не дошёл до сервера — «Нет связи с сервером», а не
  // «Failed to fetch» браузера, на всех страницах (`errorText` и `messageOf`): строка «Проверить
  // сейчас» на «Обновлении», ошибка загрузки «Копий» и поиск оболочки — он есть на каждой
  // странице
  const problems = watch(page);
  await routeUpdate(page, () => fixView());
  await page.route(/\/api\/v1\/admin\/update\/check$/, (r) => r.abort('connectionrefused'));
  await open(page, '#/admin/update');
  await expect(page.getByTestId('update-available')).toBeVisible();
  await page.getByRole('button', { name: 'Проверить сейчас' }).click();
  await expect(page.getByTestId('update-check-msg')).toHaveText('Нет связи с сервером');

  await page.route(/\/api\/v1\/admin\/backups$/, (r) => r.abort('connectionrefused'));
  await subnav(page).getByRole('link', { name: 'Копии' }).click();
  await expect(page.locator('.backups-page').getByRole('alert')).toHaveText('Не удалось получить копии: Нет связи с сервером');

  await page.route(/\/api\/v1\/search$/, (r) => r.abort('connectionrefused'));
  await page.getByRole('button', { name: 'Поиск', exact: true }).click();
  const box = page.getByRole('combobox', { name: 'Поиск по заметкам' });
  await box.fill('связь');
  const search = page.getByRole('dialog').filter({ has: box });
  await expect(search.getByRole('alert')).toHaveText('Нет связи с сервером');
  expect(problems, problems.join('\n')).toEqual([]);
});
