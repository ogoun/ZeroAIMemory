// Правило счётчиков WebUI (M8.7, ТЗ §15.1 «Правило счётчиков»; задача владельца
// k:01M8SC0YJTE4B8C2AR9BBF9HS6: «в заголовке указано, что 11 идей, отображается только одна»):
// число журнала в полосе = число записей в открывшемся списке (фильтры по умолчанию, без
// корзины); у переключателей-фильтров (вкладки «Идей», чипы статусов) — свои числа, согласованные
// между собой и с API (`GET …/counts`, `GET …/entries/counts`). Сценарии: все журналы решения E2E
// (данные global-setup и предыдущих спецификаций), «Идеи» (вкладки происхождения и чипы),
// «Вопросы» (фильтр «Без ответа»), «Словарь» (заменённые и отозванные — в списке и в числе).
// Решение «Числа E2E» и его записи создаются здесь же по токену администратора (агент).
// Снимки — в .tmp/e2e/screens/ (под .gitignore).
import { expect, test, type Locator, type Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';
import { ADMIN_STATE } from './session';
import { SOLUTION_GUID, reviewSummary } from './seed';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const screens = fileURLToPath(new URL('../../.tmp/e2e/screens/', import.meta.url));

test.use({ storageState: ADMIN_STATE, viewport: { width: 1440, height: 900 } });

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
      (r.status() === 401 && path.endsWith('/api/v1/auth/me')) || (r.status() === 404 && path.endsWith('/favicon.ico'));
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

/** REST по токену администратора (агент). */
async function api<T = Record<string, any>>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}): Promise<T> {
  const r = await fetch(`${base()}api/v1/${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      ...extra,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!r.ok) throw new Error(`${method} ${path}: HTTP ${r.status} ${await r.text()}`);
  return (r.status === 204 ? undefined : await r.json()) as T;
}

let adminUser = '';
async function me(page: Page): Promise<string> {
  if (adminUser) return adminUser;
  const r = await page.request.get(`${base()}api/v1/auth/me`);
  adminUser = ((await r.json()) as { user_id: string }).user_id;
  return adminUser;
}

/** Решение этой спецификации: числа в нём знает только она. */
const GUID = '0e2e0000-0000-4000-8000-0000000000c7';
const NAME = 'Числа E2E';
const SP = `spaces/${GUID}/entries`;

let seeded = false;

/** Записи решения «Числа E2E» — один раз на прогон сервера (решение уже есть — данные тоже: повтор
 * сценария после перезапуска исполнителя Playwright): идеи человека и агента разных статусов,
 * вопросы и термины всех статусов. Ожидаемые числа сценарии берут у сервера. */
async function seedCounts(): Promise<void> {
  if (seeded) return;
  seeded = true;
  const probe = await fetch(`${base()}api/v1/spaces/${GUID}/counts`, { headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` } });
  if (probe.ok) return;
  await api('POST', 'solutions', { agent_solution_id: GUID, name: NAME });
  const idea = (title: string, origin: 'human' | 'agent', data: Record<string, unknown> = {}) =>
    api<{ id: string; rev: number }>('POST', SP, { kind: 'idea', title, body: `${title}: замысел.`, data: { origin, ...data } });
  // идеи: человека — новая, отклонённая разбором и отклонённая человеком; агента — две новые
  // (разбор и решение по идее агента — только после «Принять как свою»)
  await idea('Числа E2E: идея человека', 'human', { priority: 'high' });
  const reviewed = await idea('Числа E2E: идея человека отклонена разбором', 'human');
  await api('POST', `entries/${reviewed.id}/review`, { outcome: 'decline', summary: reviewSummary('числа в журнале') });
  const declined = await idea('Числа E2E: идея человека отклонена', 'human');
  await api('POST', `entries/${declined.id}/decide`, { decision: 'decline', by: 'human' });
  await idea('Числа E2E: идея агента 1', 'agent');
  await idea('Числа E2E: идея агента 2', 'agent', { priority: 'low' });
  // вопросы: 2 без ответа, отвеченный, неактуальный
  const q = (title: string) => api<{ id: string; rev: number }>('POST', SP, { kind: 'question', title, body: `${title}?` });
  await q('Числа E2E: вопрос без ответа 1');
  await q('Числа E2E: вопрос без ответа 2');
  const answered = await q('Числа E2E: отвеченный вопрос');
  await api('POST', `entries/${answered.id}/answer`, { text: 'Ответ человека.', by: 'human' });
  const obsolete = await q('Числа E2E: неактуальный вопрос');
  await api('PATCH', `entries/${obsolete.id}`, { status: 'obsolete', reason: 'решили без вопроса' }, { 'If-Match': `"${obsolete.rev}"` });
  // термины: действующий, отозванный, заменённый (замена — новый действующий)
  const term = (title: string) => api<{ id: string; rev: number }>('POST', SP, { kind: 'term', title, data: { definition: `${title} — определение.` } });
  await term('Числоид');
  const retracted = await term('Счётчик-устаревший');
  await api('POST', `entries/${retracted.id}/retract`, { reason: 'термин больше не нужен' }, { 'If-Match': `"${retracted.rev}"` });
  const old = await term('Сводка-числа');
  await api('POST', `entries/${old.id}/supersede`, { kind: 'term', title: 'Сводка-числа', data: { definition: 'Сводка чисел журнала — новое определение.' } }, { 'If-Match': `"${old.rev}"` });
}

/** Числа по статусам вида у сервера (`GET …/entries/counts`). */
const statusCounts = (q: string) => api<Record<string, number>>('GET', `${SP}/counts?${q}`);
const sum = (c: Record<string, number>, keys: string[] = Object.keys(c)) => keys.reduce((n, k) => n + (c[k] ?? 0), 0);
/** Форма существительного при числе: 1 идея, 2 идеи, 5 идей. */
function forms(n: number, one: string, few: string, many: string) {
  const d = n % 10;
  const h = n % 100;
  return d === 1 && h !== 11 ? one : d >= 2 && d <= 4 && (h < 12 || h > 14) ? few : many;
}
const ideas = (n: number) => `${n} ${forms(n, 'идея', 'идеи', 'идей')}`;
/** Статусы чипа «Активные» «Идей». */
const ACTIVE = ['new', 'returned', 'proposed', 'deferred'];
/** Чип по подписи: имя кнопки — «<подпись> <число>». */
const chipIn = (group: Locator, t: string) => group.getByRole('button', { name: new RegExp(`^${t}( \\d+)?$`) });

const strip = (page: Page) => page.getByRole('navigation', { name: 'Журналы пространства' });
/** Число журнала `j` в полосе. */
async function stripNum(page: Page, j: string): Promise<number> {
  const el = strip(page).locator(`[data-count="${j}"]`);
  await expect(el).toBeVisible();
  return Number((await el.textContent())!.replace(/\s/g, ''));
}

/** Открывает журнал `j` пространства `space` по адресу. */
async function openJournal(page: Page, space: string, j: string) {
  const u = await me(page);
  await page.goto(`${base()}#/u/${u}/s/${space}/j/${j}`);
  await expect(strip(page).locator(`a[aria-current="page"]`)).toBeVisible();
}

/** Строк `rows` в списке, когда догружены все страницы («Показать ещё» / «Ещё»), — `want`. */
async function expectRows(page: Page, rows: Locator, want: number, label: string) {
  const more = page.getByRole('button', { name: /^(Показать ещё|Ещё)$/ });
  await expect(async () => {
    const m = more.first();
    if (await m.isVisible()) await m.click();
    expect(await rows.count(), label).toBe(want);
  }).toPass({ timeout: 20_000 });
}

interface SpaceCounts {
  journals: Record<string, number>;
  open: { questions: number; tasks: number };
  task_steps?: number;
}

test('journal_tab_counts_equal_lists', async ({ page }) => {
  // каждый журнал решения E2E: число в полосе — столько записей в открывшемся списке
  const problems = watch(page);
  const r = await page.request.get(`${base()}api/v1/spaces/${SOLUTION_GUID}/counts`);
  expect(r.status()).toBe(200);
  const c = (await r.json()) as SpaceCounts;
  const rowsOf: Record<string, (p: Page) => Locator> = {
    changelog: (p) => p.getByRole('feed', { name: 'Лента changelog' }).locator('[data-entry]'),
    releases: (p) => p.getByRole('list', { name: 'Релизы' }).locator('button.rel'),
    reports: (p) => p.locator('article.report-card[data-report]'),
    insights: (p) => p.locator('tr[data-entry]'),
    glossary: (p) => p.locator('[data-term]'),
    ideas: (p) => p.getByRole('feed', { name: 'Лента идей' }).locator('article.idea'),
    questions: (p) => p.locator('[data-question]'),
    vault: (p) => p.locator('[data-vault]'),
  };
  for (const [j, rows] of Object.entries(rowsOf)) {
    await openJournal(page, SOLUTION_GUID, j);
    const n = await stripNum(page, j);
    expect(n, `${j}: число полосы — как у сервера`).toBe(c.journals[j]);
    await expectRows(page, rows(page), n, j);
  }

  // «Код»: число — файлы карты, столько же в «1–50 из N» вкладки «Файлы»
  await openJournal(page, SOLUTION_GUID, 'code');
  const code = await stripNum(page, 'code');
  if (code === 0) await expect(page.getByText('Карты кода нет.')).toBeVisible();
  else await expect(page.getByTestId('code-files-total')).toHaveText(new RegExp(` из ${code}$`));

  // «Задачи»: доска — задачи верхнего уровня (сумма колонок), шаги планов — свёрнуты под общими и
  // названы строкой над доской; вместе — число журнала
  await openJournal(page, SOLUTION_GUID, 'tasks');
  const tasks = await stripNum(page, 'tasks');
  const steps = c.task_steps ?? 0;
  const tiles = page.locator('.board section.col article.task[data-task]');
  await expectRows(page, tiles, tasks - steps, 'tasks');
  const cols = page.locator('.board section.col h2 > span.muted');
  const colSum = (await cols.allTextContents()).reduce((n, t) => n + Number(t || 0), 0);
  expect(colSum + steps).toBe(tasks);
  if (steps > 0) await expect(page.getByTestId('task-steps-line')).toContainText(`${steps} шаг`);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('ideas_tab_and_chip_counts_agree', async ({ page }) => {
  const problems = watch(page);
  await seedCounts();
  const [all, human, agent] = await Promise.all([statusCounts('kind=idea'), statusCounts('kind=idea&origin=human'), statusCounts('kind=idea&origin=agent')]);
  // данные сценария: идеи обоих происхождений, новые и отклонённые
  expect(human.new).toBeGreaterThan(0);
  expect(agent.new).toBeGreaterThan(0);
  expect(all.declined).toBeGreaterThan(0);
  await openJournal(page, GUID, 'ideas');
  const n = await stripNum(page, 'ideas');
  expect(n).toBe(sum(all));
  const tab = (t: string) => page.getByRole('tab', { name: new RegExp(`^${t}(,|$)`) });
  const chips = page.getByRole('group', { name: 'Статус идей' });
  const chip = (t: string) => chipIn(chips, t);
  const feed = page.getByRole('feed', { name: 'Лента идей' }).locator('article.idea');

  // по умолчанию — «Все» и «Все»: лента = число журнала = числа вкладки и чипа
  await expect(tab('Все')).toHaveAttribute('aria-selected', 'true');
  await expect(chip('Все')).toHaveAttribute('aria-pressed', 'true');
  await expect(tab('Все')).toHaveAccessibleName(`Все, ${ideas(n)}`);
  await expect(tab('Мои')).toHaveAccessibleName(`Мои, ${ideas(sum(human))}`);
  await expect(tab('От агента')).toHaveAccessibleName(`От агента, ${ideas(sum(agent))}`);
  expect(sum(human) + sum(agent)).toBe(n);
  await expectRows(page, feed, n, 'ideas «Все»');
  // чипы — как у сервера, сумма статусов = «Все»
  await expect(chips.getByRole('button')).toHaveText([
    `Активные ${sum(all, ACTIVE)}`,
    `Непросмотрено ${all.new}`,
    `На доработку ${all.returned}`,
    `В плане ${all.accepted}`,
    `Отклонена ${all.declined}`,
    `Сделано ${all.done}`,
    `Отложена ${all.deferred}`,
    `Предложена ${all.proposed}`,
    `Все ${n}`,
  ]);
  await page.screenshot({ path: `${screens}counts-ideas.png`, fullPage: true });

  // чип «Активные»: числа вкладок — их ленты при этом чипе, «Мои» + «От агента» = «Все»
  await chip('Активные').click();
  await expect(tab('Все')).toHaveAccessibleName(`Все, ${ideas(sum(all, ACTIVE))}`);
  await expect(tab('Мои')).toHaveAccessibleName(`Мои, ${ideas(sum(human, ACTIVE))}`);
  await expect(tab('От агента')).toHaveAccessibleName(`От агента, ${ideas(sum(agent, ACTIVE))}`);
  await expectRows(page, feed, sum(all, ACTIVE), 'ideas «Активные»');
  // вкладка «Мои»: чипы — числа идей человека (сервер с `origin=human`), лента — число вкладки
  await tab('Мои').click();
  await expect(chip('Все')).toHaveText(`Все ${sum(human)}`);
  await expect(chip('Отклонена')).toHaveText(`Отклонена ${human.declined}`);
  await expectRows(page, feed, sum(human, ACTIVE), 'ideas «Мои»/«Активные»');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('questions_unanswered_filter', async ({ page }) => {
  const problems = watch(page);
  await seedCounts();
  const c = await statusCounts('kind=question');
  const { open, answered, obsolete } = c;
  expect(open).toBeGreaterThan(0);
  expect(answered).toBeGreaterThan(0);
  expect(obsolete).toBeGreaterThan(0);
  await openJournal(page, GUID, 'questions');
  const n = await stripNum(page, 'questions');
  expect(n).toBe(open + answered + obsolete);
  const chips = page.getByRole('group', { name: 'Статус вопросов' });
  const chip = (t: string) => chipIn(chips, t);
  const rows = page.locator('[data-question]');
  // чипы с числами сервера; «Все» по умолчанию — лента = число журнала
  await expect(chips.getByRole('button')).toHaveText([`Без ответа ${open}`, `Отвеченные ${answered}`, `Неактуальные ${obsolete}`, `Все ${n}`]);
  await expect(chip('Все')).toHaveAttribute('aria-pressed', 'true');
  await expectRows(page, rows, n, 'questions «Все»');
  // метка журнала «без ответа N» — то же число и те же слова, что у чипа
  await expect(strip(page).getByText(`без ответа ${open}`, { exact: true })).toBeVisible();

  // «Без ответа» — фильтр на сервере (`status=open`): только открытые
  const req = page.waitForRequest((r) => r.url().includes('kind=question') && r.url().includes('status=open'));
  await chip('Без ответа').click();
  await req;
  await expect(chip('Без ответа')).toHaveAttribute('aria-pressed', 'true');
  await expectRows(page, rows, open, 'questions «Без ответа»');
  await expect(rows.locator('.chip.status')).toHaveText(Array(open).fill('открыт'));
  await page.screenshot({ path: `${screens}counts-questions.png`, fullPage: true });

  // ответ из ленты «Без ответа»: вопрос уходит из неё, числа чипов и метка — заново
  const first = rows.first();
  const title = (await first.locator('h2').textContent())!;
  await first.getByRole('textbox', { name: /^Ответ на вопрос/ }).fill('Ответ из WebUI.');
  await first.getByRole('button', { name: 'Ответить' }).click();
  await expect(page.locator('[data-question]').filter({ hasText: title })).toHaveCount(0);
  await expect(chip('Без ответа')).toHaveText(`Без ответа ${open - 1}`);
  await expect(chip('Отвеченные')).toHaveText(`Отвеченные ${answered + 1}`);
  await expect(chip('Все')).toHaveText(`Все ${n}`);
  if (open > 1) await expect(strip(page).getByText(`без ответа ${open - 1}`, { exact: true })).toBeVisible();
  else await expect(strip(page).getByText(/^без ответа /)).toHaveCount(0);
  await expectRows(page, rows, open - 1, 'questions «Без ответа» после ответа');

  // «Неактуальные» и снова «Все»
  await chip('Неактуальные').click();
  await expectRows(page, rows, obsolete, 'questions «Неактуальные»');
  await chip('Все').click();
  await expectRows(page, rows, n, 'questions «Все» после ответа');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('glossary_lists_all_statuses_like_its_count', async ({ page }) => {
  const problems = watch(page);
  await seedCounts();
  const c = await statusCounts('kind=term');
  const { active, superseded, retracted } = c;
  expect(superseded).toBeGreaterThan(0);
  expect(retracted).toBeGreaterThan(0);
  await openJournal(page, GUID, 'glossary');
  const n = await stripNum(page, 'glossary');
  expect(n).toBe(active + superseded + retracted);
  const chips = page.getByRole('group', { name: 'Статус терминов' });
  const chip = (t: string) => chipIn(chips, t);
  const rows = page.locator('[data-term]');
  await expect(chips.getByRole('button')).toHaveText([`Действующие ${active}`, `Заменённые ${superseded}`, `Отозванные ${retracted}`, `Все ${n}`]);
  await expect(chip('Все')).toHaveAttribute('aria-pressed', 'true');
  // до M8.7 список показывал только действующие (число журнала — все живые термины)
  await expectRows(page, rows, n, 'glossary «Все»');
  await expect(rows.filter({ hasText: 'Счётчик-устаревший' }).locator('[data-status="retracted"]')).toHaveText('отозван');
  await expect(rows.locator('[data-status="superseded"]')).toHaveText(Array(superseded).fill('заменён'));
  await page.screenshot({ path: `${screens}counts-glossary.png`, fullPage: true });
  // «Действующие» — словарь агента (`GET …/glossary`)
  await chip('Действующие').click();
  const dict = await api<{ items: unknown[] }>('GET', `spaces/${GUID}/glossary`);
  expect(dict.items.length).toBe(active);
  await expectRows(page, rows, active, 'glossary «Действующие»');
  await chip('Отозванные').click();
  await expectRows(page, rows, retracted, 'glossary «Отозванные»');
  expect(problems, problems.join('\n')).toEqual([]);
});
