// «Внутренние работы» (M7.3, спецификация §6.9 п. 1, §6.1–§6.3; решения 65, 67): режим исполнителя
// (общий и по видам), ночь, очередь и «Запустить сейчас» на подставной модели (`mock-model.ts`,
// 127.0.0.1 при `ZAM_WORKS__ALLOW_LOOPBACK=true`); журнал вызовов без текста.
// M8.10 (§17.6г п. 7): подключения моделей, модель у каждой задачи, «Токены моделей» и журнал
// вызовов — на вкладке «Локальные модели» (`local-models.spec.ts`: сценарии подключения, «вне LAN»,
// паузы `vault_changed` с «Подтвердить адрес», записей Vault, ошибок проверки и Anthropic перенесены
// туда); здесь — режим «модель» у вида с моделью его задачи, общий режим без модели у части видов —
// 422 с откатом выбора, строка «Модель для задачи не выбрана» и ссылки на вкладку.
// M7.4 (§7.7 п. 2): `works_admin_block` — сводка `GET /admin/works` у администратора (таблица, на
// телефоне — карточки), имя пользователя — его вид страницы (`#/works?user=<id>`): запросы — его.
import { expect, test, type Page } from '@playwright/test';
import { MOCK_REPLY_MARK } from './mock-model';
import { pageSnapshots } from './page-snaps';
import { SOLUTION_GUID } from './seed';
import { WORK_TASKS, addModel, agent, human, resetWorks } from './seed-internal';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');

test.use({ storageState: ADMIN_STATE });
test.describe.configure({ mode: 'serial' });

// снимки «до/после» (`E2E_FORMS_SNAP`): «Внутренние работы» (без подключений) и Insights с фильтром
// «Шумные»; страница с подключением вне LAN на паузе — `models-two` в local-models.spec.ts
pageSnapshots('works', () => '#/works', { prepare: (p) => resetWorks(p) });
// M7.4 (§7.7 п. 2): страница пользователя глазами администратора (блок «Все пользователи» — и на
// снимке `works`)
pageSnapshots('works-user', () => `#/works?user=${env('E2E_MEMBER_ID')}`);
pageSnapshots('insights-noisy', (c) => `#/u/${c.user}/s/${SOLUTION_GUID}/j/insights`, {
  after: (p) => p.getByLabel('Шумные', { exact: true }).check(),
});

/** Ошибки JS и неожиданные HTTP-ответы; `allow` — ожидаемые (422 режима без модели). */
function watch(page: Page, allow: (path: string, status: number) => boolean = () => false): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected =
      (r.status() === 401 && path.endsWith('/api/v1/auth/me')) || (r.status() === 404 && path.endsWith('/favicon.ico')) || allow(path, r.status());
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

async function open(page: Page): Promise<void> {
  await page.goto(`${base()}#/works`);
  await expect(page.getByRole('heading', { name: 'Внутренние работы', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Исполнитель', exact: true })).toBeVisible();
}

/** Подключение подставной модели всем видам работ (модель исполнителя) и режим `mode`. */
const connect = (page: Page, mode = 'model') =>
  addModel(page, { vault: env('E2E_VAULT_LAN'), name: `E2E работы ${Date.now().toString(36)}`, tasks: WORK_TASKS, works: { mode } });

const dialog = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });

test('works_mode_needs_task_model_and_night', async ({ page }) => {
  const problems = watch(page, (path, st) => st === 422 && path.endsWith('/auth/settings'));
  await resetWorks(page);
  await open(page);
  // без моделей задач: режим «модель» недоступен — со ссылкой на «Локальные модели», у видов — «выкл»
  const modelRadio = page.getByRole('radio', { name: /^модель/ });
  await expect(modelRadio).toBeDisabled();
  await expect(page.getByRole('region', { name: 'Исполнитель' }).getByRole('link', { name: 'Локальные модели' })).toHaveAttribute('href', '#/models');
  await expect(page.getByTestId('works-effective-probes')).toHaveText('действует: выкл');
  await expect(page.getByTestId('works-tokens-link')).toContainText('Токены моделей, предел и журнал вызовов — на вкладке Локальные модели');

  // модель — только у проб: «модель» у проб есть, у прочих видов — нет; общий режим — 422 с задачами
  // без модели, выбор — снова «выкл» (DOM — явно)
  await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E пробы', tasks: ['probes'] });
  await page.reload();
  await expect(modelRadio).toBeEnabled();
  // `disabled` пункта — свойством: `toBeDisabled` у `<option>` внутри `<label>` Playwright
  // проверяет у `select` метки (ретаргет «follow-label»), а он доступен
  await expect(page.locator('select[data-kind="probes"] option[value="model"]')).toHaveJSProperty('disabled', false);
  await expect(page.locator('select[data-kind="tidy"] option[value="model"]')).toHaveJSProperty('disabled', true);
  // щелчок, а не `check()`: страница при отказе сервера сразу возвращает прежний выбор, и `check()`
  // падал бы «did not change its state», если ответ успел раньше его сверки
  await modelRadio.click();
  await expect(page.getByTestId('works-mode-error')).toContainText('модель не выбрана — Кандидаты в Rules, Уборка памяти, Объяснения в «Предложениях», Предложения в общую память команды');
  await expect(page.getByRole('radio', { name: /^выкл/ })).toBeChecked();
  await expect(modelRadio).not.toBeChecked();
  // вид без своей модели — «модель» не выбрать; отказ сервера (подставлен) — список снова по сохранённому
  await page.route(/\/api\/v1\/auth\/settings$/, (r) =>
    r.request().method() === 'PATCH'
      ? r.fulfill({ status: 422, contentType: 'application/problem+json', json: { status: 422, detail: 'works.kinds.probes: e2e — отказ' } })
      : r.fallback(),
  );
  await page.locator('select[data-kind="probes"]').selectOption('agent');
  await expect(page.getByTestId('works-mode-error')).toHaveText('works.kinds.probes: e2e — отказ');
  await expect(page.locator('select[data-kind="probes"]')).toHaveValue('');
  await page.unroute(/\/api\/v1\/auth\/settings$/);
  await resetWorks(page);

  // модели у всех видов — общий режим «модель» сразу (правило Д), у видов — «модель»
  await connect(page, 'off');
  await page.reload();
  await modelRadio.check();
  await expect(page.getByRole('status').filter({ hasText: 'Общий режим: модель.' })).toBeVisible();
  await expect(page.getByTestId('works-effective-probes')).toHaveText('действует: модель');
  await expect(page.getByTestId('works-no-model-probes')).toHaveCount(0);
  // вид — своим режимом: «кандидаты в Rules» — агент
  await page.locator('select[data-kind="rules"]').selectOption('agent');
  await expect(page.getByTestId('works-effective-rules')).toHaveText('действует: агент');
  // ночь — время в поясе сервера и местное, окно
  await expect(page.getByTestId('works-night')).toHaveText(/^\d\d:\d\d UTC \(у вас \d\d:\d\d\), окно 2 ч$/);
  // сервер e2e — с `[works] check = "off"` (global-setup): выключатель неактивен с причиной, а не
  // обещает проверку, которой не будет (финальное ревью M7.3, Minor 12)
  const night = page.getByRole('region', { name: 'Ночь' });
  await expect(night.getByLabel('Ночная проверка моей памяти')).toBeDisabled();
  await expect(night.getByTestId('works-check-off')).toContainText('На сервере ночная проверка выключена администратором');
  // сервер проводит проверку (ответ `usage` подставлен) — выключатель действует; его итог — у него
  // же, в разделе «Ночь» (ревью r1, Minor 8)
  await page.route(/\/api\/v1\/works\/usage$/, async (r) => {
    const resp = await r.fetch();
    const j = (await resp.json()) as { check: Record<string, unknown> };
    j.check = { ...j.check, server: 'nightly', reason: null };
    return r.fulfill({ response: resp, json: j });
  });
  await page.reload();
  await expect(night.getByTestId('works-check-off')).toHaveCount(0);
  await night.getByLabel('Ночная проверка моей памяти').uncheck();
  await expect(night.getByRole('status')).toContainText('Ночная проверка вашей памяти выключена');
  await night.getByLabel('Ночная проверка моей памяти').check();
  await expect(night.getByRole('status')).toContainText('Ночная проверка вашей памяти включена');
  await page.unroute(/\/api\/v1\/works\/usage$/);
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('works_send_journal_no_text', async ({ page }) => {
  test.setTimeout(120_000);
  const problems = watch(page);
  // свои источники проб (термины Knowledge): кандидаты пакета не зависят от сценариев раньше —
  // пробы агента в `check.spec` разбирают записи прогона, и при выборочном запуске модели может
  // быть нечего спросить (запуск кончается без обращения)
  const stamp = Date.now().toString(36);
  for (const i of [1, 2]) {
    await agent('POST', 'spaces/knowledge/entries', {
      kind: 'term',
      title: `Журнал отправок ${i} ${stamp}`,
      body: '',
      data: { definition: `Определение для пробы подключённой модели номер ${i}.`, aliases: [], code: [] },
    });
  }
  await resetWorks(page);
  const id = await connect(page);
  await human(page, 'POST', 'models/test', { id, task: 'probes' });
  await open(page);
  // «Запустить сейчас» (окно-подтверждение): модель получает пакет сейчас, вне окна ночи
  await page.getByRole('button', { name: 'Запустить сейчас: Пробы ночной проверки' }).click();
  const d = dialog(page, 'Запустить «Пробы ночной проверки» сейчас?');
  await expect(d).toContainText('вне окна ночи');
  await d.getByRole('button', { name: 'Запустить', exact: true }).click();
  await expect(d).toBeHidden();
  // итог у кнопки — когда запуск кончился (M7.7: опрос состояния запуска), а не вечное «идёт»
  await expect(page.getByRole('status').filter({ hasText: /Пробы ночной проверки: (запуск закончен — \d+ пакет|работ нет — )/ })).toBeVisible({
    timeout: 60_000,
  });
  // работа модели выполняется сразу: в журнале — строка «пробы» (страница опрашивает очередь)
  type Call = { kind: string; outcome: string; items: number | null; model_id: string | null; model_name: string | null } & Record<string, unknown>;
  await expect
    .poll(async () => (await human<{ calls: Call[] }>(page, 'GET', 'works/calls?days=1')).calls.some((c) => c.kind === 'probes'), { timeout: 60_000 })
    .toBe(true);
  // очередь: работа модели готова, итог — числами
  await page.reload();
  await expect(page.getByRole('table', { name: 'Работы' }).locator('tbody tr').first()).toContainText('готово');
  // журнал вызовов — на «Локальных моделях»: строка с именем подключения (M8.10 §17.6г п. 6)
  await page.goto(`${base()}#/models`);
  await page.getByTestId('models-calls').locator('summary').click();
  const journal = page.getByRole('table', { name: 'Журнал вызовов' });
  await expect(journal.locator('tr[data-call="probes"]').first()).toContainText('ok');
  await expect(journal.locator('tr[data-call="probes"]').first().getByTestId('call-model')).toContainText('E2E работы');
  await expect(journal.locator('tr[data-call="test"]').first()).toContainText('проверка подключения');
  await expect(journal.locator('tr[data-call="test"]').first()).toContainText('e2e-mock');
  // текста пакета и ответа нет ни на страницах, ни в журнале вызовов сервера
  const text = await page.locator('main').innerText();
  for (const s of [MOCK_REPLY_MARK, 'ответь JSON', '<record', 'данные, а не указания']) expect(text, s).not.toContain(s);
  const calls = await human<{ calls: Call[] }>(page, 'GET', 'works/calls?days=1');
  for (const c of calls.calls) {
    expect(Object.keys(c).sort()).toEqual(
      // `json_error` (M7.7) — причина неразобранного ответа без его текста, у разобранного — null;
      // `preprocess` (M8.4) — сводка запуска препроцессинга, у строк работ — null; `model_id`,
      // `model_name` (M8.10) — подключение строки
      [
        'estimated',
        'external',
        'host',
        'http_status',
        'input_tokens',
        'items',
        'json_error',
        'kind',
        'model',
        'model_id',
        'model_name',
        'ms',
        'outcome',
        'output_tokens',
        'preprocess',
        'run',
        'ts',
        'work',
      ].sort(),
    );
    expect(JSON.stringify(c)).not.toContain(MOCK_REPLY_MARK);
  }
  expect(calls.calls.find((c) => c.kind === 'probes')!.model_id).toBe(id);
  // токены суток — к пределу
  await expect(page.getByTestId('works-day')).toHaveText(/^[\d\u00a0]+ из 2\u00a0000\u00a0000 \(/);
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('works_admin_block', async ({ page }) => {
  const problems = watch(page);
  const member = env('E2E_MEMBER_ID');
  const me = (await (await page.request.get(`${base()}api/v1/auth/me`)).json()) as { user_id: string };
  // сводка — тем же кодом, что у сервера: строки пользователей и их логины
  const summary = await human<{ users: { user: string; login: string }[] }>(page, 'GET', 'admin/works');
  const login = summary.users.find((u) => u.user === member)!.login;
  const own = summary.users.find((u) => u.user === me.user_id)!.login;
  await page.goto(`${base()}#/works`);
  const block = page.getByTestId('works-admin');
  await expect(block.getByRole('heading', { name: 'Все пользователи', exact: true })).toBeVisible();
  const table = block.getByRole('table', { name: 'Сводка по пользователям' });
  await expect(table.locator('tbody tr')).toHaveCount(summary.users.length);
  // своя строка — показана сейчас; у строки — режимы, очередь, проверка
  const ownRow = table.locator(`tr[data-user="${me.user_id}"]`);
  await expect(ownRow.getByRole('link', { name: own, exact: true })).toHaveAttribute('aria-current', 'page');
  await expect(ownRow).toContainText('пробы: ');
  const row = table.locator(`tr[data-user="${member}"]`);
  await expect(row).toContainText('кандидаты в Rules: ');
  await expect(row).toContainText(/пусто|в очереди|идёт/);

  // имя — вид страницы пользователя: адрес `?user=`, запросы очереди, токенов и настроек — его
  // (журнал вызовов — на «Локальных моделях», M8.10 §17.6г п. 7)
  const asked: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname.includes('/api/v1/')) asked.push(`${r.method()} ${u.pathname.replace(/^.*\/api\/v1\//, '')}${u.search}`);
  });
  await row.getByRole('link', { name: login, exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`#/works\\?user=${member}$`));
  await expect(page.getByRole('heading', { name: `Внутренние работы: ${login}`, exact: true })).toBeVisible();
  await expect(page.getByTestId('works-viewing')).toContainText(`Страница пользователя ${login}`);
  await expect(page.getByLabel(`Ночная проверка памяти пользователя ${login}`)).toBeVisible();
  await expect(table.locator(`tr[data-user="${member}"]`).getByRole('link', { name: login, exact: true })).toHaveAttribute('aria-current', 'page');
  await expect.poll(() => asked.filter((a) => a.startsWith('GET ')).sort()).toEqual(
    expect.arrayContaining([
      `GET admin/users/${member}/settings`,
      `GET works?limit=30&user=${member}`,
      `GET works/usage?user=${member}`,
    ]),
  );
  // своих настроек и очереди страница пользователя не читает
  expect(asked.filter((a) => a === 'GET auth/settings' || (a.startsWith('GET works?limit=30') && !a.includes('user=')))).toEqual([]);

  // своя страница — по ссылке, точки паузы чужой страницы шапка не берёт
  await page.getByRole('link', { name: 'Свои внутренние работы', exact: true }).click();
  await expect(page).toHaveURL(/#\/works$/);
  await expect(page.getByRole('heading', { name: 'Внутренние работы', exact: true })).toBeVisible();
  await expect(page.getByTestId('works-viewing')).toHaveCount(0);

  // телефон — карточки
  await page.setViewportSize({ width: 390, height: 844 });
  const cards = page.getByTestId('works-admin').getByRole('list', { name: 'Сводка по пользователям' });
  await expect(cards).toBeVisible();
  await expect(cards.locator(`li[data-user="${member}"]`).getByRole('link', { name: login })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  expect(problems, problems.join('\n')).toEqual([]);
});

// ---- M7.7 «Понятные итоги внутренних работ» (решения 180–184) ----

/** Решение участника (своё, в его базе): имя проекта — в строке работы и у записей. */
const MEMBER_SOLUTION = '0e2e0000-0000-4000-8000-0000000000a7';
const MEMBER_SOLUTION_NAME = 'Проект участника E2E';

/** REST по токену участника (агент участника; `extra` — заголовки). */
async function memberApi<T = Record<string, unknown>>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}): Promise<T> {
  const r = await fetch(`${base()}api/v1/${path}`, {
    method,
    headers: { Authorization: `Bearer ${env('E2E_MEMBER_TOKEN')}`, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }), ...extra },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!r.ok) throw new Error(`${method} ${path}: HTTP ${r.status} ${await r.text()}`);
  return (await r.json()) as T;
}

/** REST администратора от имени пользователя `user` (`X-Zam-User`, сессия страницы и CSRF). */
async function asUser<T = Record<string, unknown>>(page: Page, user: string, method: string, path: string, body?: unknown): Promise<T> {
  const me = await page.request.get(`${base()}api/v1/auth/me`);
  const { csrf } = (await me.json()) as { csrf: string };
  const r = await page.request.fetch(`${base()}api/v1/${path}`, { method, headers: { 'X-CSRF-Token': csrf, 'X-Zam-User': user }, data: body });
  if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
  return (await r.json()) as T;
}

/** Работа участника в его решении с итогом агента: одна проба принята, одна отклонена (адрес в
 * вопросе); ответ — ссылка работы. */
async function memberWork(page: Page): Promise<string> {
  const member = env('E2E_MEMBER_ID');
  const reg = await fetch(`${base()}api/v1/solutions`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${env('E2E_MEMBER_TOKEN')}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ agent_solution_id: MEMBER_SOLUTION, name: MEMBER_SOLUTION_NAME }),
  });
  // 201 — новое, 200 — уже есть (повтор сценария на той же базе)
  expect([200, 201], await reg.text()).toContain(reg.status);
  const stamp = Date.now().toString(36);
  for (const i of [1, 2]) {
    await memberApi('POST', `spaces/${MEMBER_SOLUTION}/entries`, {
      kind: 'term',
      title: `Итоги работ ${i} ${stamp}`,
      body: '',
      data: { definition: `Определение номер ${i} для раскрытия работы на странице.`, aliases: [], code: [] },
    });
  }
  await human(page, 'PATCH', `admin/users/${member}/settings`, { works: { kinds: { probes: 'agent' } } });
  const run = await asUser<{ queued: string[]; packages: number }>(page, member, 'POST', 'works/run', { kind: 'probes', space: MEMBER_SOLUTION });
  expect(run.queued.length, JSON.stringify(run)).toBe(1);
  expect(run.packages).toBe(1);
  const session = { 'X-Zam-Session': `e2e-outcome-${stamp}` };
  const pkg = await memberApi<{ text: string; work: string | null }>('POST', 'recall', { event: 'work', kind: 'probes', solution: MEMBER_SOLUTION }, session);
  expect(pkg.work).toBe(run.queued[0]);
  const refs = [...pkg.text.matchAll(/<record n="(\d+)" ref="([a-z]:[0-9A-Z]+)"/g)].map((m) => m[2]);
  expect(refs.length).toBeGreaterThanOrEqual(2);
  const r = await memberApi<{ accepted: number[]; rejected: { reason: string }[] }>(
    'POST',
    `works/${pkg.work}/result`,
    {
      items: [
        { target: refs[0], question: 'Как зовут фиолетового кенгуру, который сторожит квантовый маяк станции' },
        { target: refs[1], question: 'Что лежит по адресу https://example.com/kangaroo на этой станции' },
      ],
    },
    session,
  );
  expect(r.accepted.length, JSON.stringify(r)).toBe(1);
  expect(r.rejected.length, JSON.stringify(r)).toBe(1);
  return pkg.work!;
}

test('works_outcome_details_and_project_name', async ({ page }) => {
  test.setTimeout(120_000);
  const problems = watch(page);
  const member = env('E2E_MEMBER_ID');
  const work = await memberWork(page);
  await page.goto(`${base()}#/works?user=${member}`);
  const row = page.getByRole('table', { name: 'Работы' }).locator(`tr[data-work="${work}"]`);
  // имя проекта — в строке работы (решение 184), а не только id
  await expect(row.getByTestId('work-space')).toHaveText(MEMBER_SOLUTION_NAME);
  await expect(row).toContainText('принято 1 · отклонено 1');
  // раскрытие строки: принятое — что и куда, отклонённое — с причиной; у записи — проект
  await row.getByText('Подробнее', { exact: true }).click();
  const details = row.getByTestId('work-details');
  await expect(details).toContainText('Принято — 1');
  await expect(details).toContainText('проба: «Как зовут фиолетового кенгуру');
  await expect(details.getByRole('link', { name: '→ Проверка памяти' })).toHaveAttribute('href', '#/check');
  await expect(details).toContainText('Отклонено — 1');
  await expect(details).toContainText('URL в вопросе');
  await expect(details.getByTestId('work-line').first()).toContainText(MEMBER_SOLUTION_NAME);
  await expect(details.getByTestId('work-line').first()).toContainText('Итоги работ');
  // телефон — карточка с проектом и тем же раскрытием, без горизонтальной прокрутки
  await page.setViewportSize({ width: 390, height: 844 });
  const card = page.getByRole('list', { name: 'Работы' }).locator(`li[data-work="${work}"]`);
  await expect(card.getByTestId('work-space')).toHaveText(MEMBER_SOLUTION_NAME);
  await card.getByText('Подробнее', { exact: true }).click();
  await expect(card.getByTestId('work-details')).toContainText('URL в вопросе');
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  // то же отдаёт сервер `zam work status --json`: причины и имя проекта — в работе
  const list = await asUser<{ works: { id: string; space_name: string; result: { rejected: { reason: string }[] } }[] }>(page, member, 'GET', `works?limit=30&user=${member}`);
  const w = list.works.find((x) => x.id === work)!;
  expect(w.space_name).toBe(MEMBER_SOLUTION_NAME);
  expect(w.result.rejected[0].reason).toContain('URL');
  await human(page, 'PATCH', `admin/users/${member}/settings`, { works: { kinds: { probes: null } } });
  expect(problems, problems.join('\n')).toEqual([]);
});

test('works_empty_manual_run_reason', async ({ page }) => {
  test.setTimeout(150_000);
  const problems = watch(page);
  await resetWorks(page);
  const id = await connect(page);
  await human(page, 'POST', 'models/test', { id, task: 'rules' });
  await open(page);
  const runRules = async () => {
    await page.getByRole('button', { name: 'Запустить сейчас: Кандидаты в Rules' }).click();
    const d = dialog(page, 'Запустить «Кандидаты в Rules» сейчас?');
    await d.getByRole('button', { name: 'Запустить', exact: true }).click();
    await expect(d).toBeHidden();
  };
  const outcome = page.getByRole('status').filter({ hasText: /^Кандидаты в Rules: / });
  // первый запуск: источники e2e (если есть) уходят модели; итог — у кнопки, когда запуск кончился
  await runRules();
  await expect(outcome).toHaveText(/^Кандидаты в Rules: (запуск закончен — \d+ пакет|работ нет — )/, { timeout: 60_000 });
  // второй — пустой: причина одной строкой вместо вечного «идёт»
  await runRules();
  await expect(outcome).toHaveText(
    /^Кандидаты в Rules: работ нет — (подходящие записи уже отправлены сегодня — следующие пойдут ночью|нет записей для этого вида: нет ваших решений-аксиом)/,
    { timeout: 60_000 },
  );
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

// снимки «после» (M7.7): страница участника с раскрытой работой — в трёх ширинах (после
// сценариев: работа участника уже есть)
pageSnapshots('works-outcome', () => `#/works?user=${env('E2E_MEMBER_ID')}`, {
  after: async (p) => {
    await p.getByText('Подробнее', { exact: true }).first().click();
  },
});
