// Участник «только чтение» (M7.7, спецификация §13.6; решение владельца 2026-11-29 «Скрывай,
// максимум удобства должно быть»): участник `ro` общего решения не видит действий записи на
// страницах заметок (дерево, «Править», «Откатить к этой») и журналов (Insights, Задачи, Вопросы,
// Идеи, Changelog, Словарь, Releases, Vault), решений в «Предложениях» нет; в шапке журнала — метка
// «только чтение · владелец …» с подсказкой, у заметки — строка «Только чтение: доступ выдан
// владельцем решения»; чтение, «Связи», история (просмотр) и оценка «Полезно» остаются. Участник
// `rw` и владелец решения те же действия видят, администратор от имени участника `ro` — тоже (ему
// можно всё). Снимки участника `ro` — в трёх ширинах (`.tmp/e2e/screens/readonly/`). Гонка (режим
// сменили, пока страница открыта: 403 прежним текстом) — `journal_trash_ro_race_403` в
// journals.spec.ts. Смена режима владельцем в «Моих решениях» (M7.7, задача 6б, решения 205–208):
// `rw → ro → rw` окном-подтверждением, участник в своей сессии после `ro` не видит действий записи,
// после `rw` — снова видит; снимки «Моих решений» — в трёх ширинах.
import { expect, test, type Browser, type BrowserContext, type Locator, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { loginChangingPassword } from './login';
import { pageCtx, userSession } from './mobile-pages';
import { TIDY_RETRACT, tidyRetractCard } from './seed-internal';
import { ADMIN_STATE } from './session';
import { VIEWPORTS, noHorizontalScroll, touch } from './viewports';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const screens = fileURLToPath(new URL('../../.tmp/e2e/screens/readonly/', import.meta.url));

test.use({ storageState: ADMIN_STATE });

const SOLUTION = 'Только чтение E2E';
const NOTE = 'Заметка участника';
const T = {
  insight: 'Решение E2E: только чтение',
  task: 'Задача E2E: только чтение',
  question: 'Вопрос E2E: где показать метку?',
  idea: 'Идея E2E: только чтение',
  changelog: 'Запись E2E: только чтение',
  term: 'Метка только чтения',
};
const HINT = 'Только чтение: доступ выдан владельцем решения (admin). Чтобы писать, попросите владельца разрешить запись.';

/** Запрос агента (по умолчанию — токен администратора): наполнение решения. */
async function agentApi<T>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}, token = env('E2E_ADMIN_TOKEN')) {
  const r = await fetch(`${base()}api/v1/${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      ...extra,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!r.ok) throw new Error(`${method} ${path}: HTTP ${r.status} ${await r.text()}`);
  return (r.status === 204 ? undefined : await r.json()) as T;
}

interface Seed {
  guid: string;
  note: string;
  insight: string;
  task: string;
  question: string;
  idea: string;
  term: string;
}

/** Общее решение `name` владельца токена `token` (по умолчанию — администратора): заметка с двумя
 * ревизиями и по записи в каждом журнале. */
async function seedSolution(token = env('E2E_ADMIN_TOKEN'), name = SOLUTION): Promise<Seed> {
  const guid = randomUUID();
  const api = <T>(method: string, path: string, body?: unknown, extra: Record<string, string> = {}) => agentApi<T>(method, path, body, extra, token);
  await api('POST', 'solutions', { agent_solution_id: guid, name });
  type Rec = { id: string; rev: number };
  const entry = (body: Record<string, unknown>) => api<Rec>('POST', `spaces/${guid}/entries`, body);
  const note = await api<{ id: string; current_rev: number }>('POST', 'nodes', {
    space: guid,
    path: `Материалы/${NOTE}`,
    kind: 'note',
    content: `# ${NOTE}\n\nПервая версия.\n`,
  });
  await api('PUT', `nodes/${note.id}`, { content: `# ${NOTE}\n\nВторая версия: участник читает.\n` }, { 'If-Match': `"${note.current_rev}"` });
  const insight = await entry({ kind: 'insight', title: T.insight, body: 'Участнику ro — без действий записи.', data: { kind: 'decision' }, force: true });
  const task = await entry({ kind: 'task', title: T.task, body: 'Проверить страницы участника.', data: { next_step: 'открыть журналы' } });
  const question = await entry({
    kind: 'question',
    title: T.question,
    body: 'Шапка или карточка?',
    data: { options: [{ key: 'a', text: 'шапка' }, { key: 'b', text: 'карточка' }] },
  });
  const idea = await entry({ kind: 'idea', title: T.idea, body: 'Замысел участника.', data: { origin: 'human' } });
  await entry({ kind: 'changelog', title: T.changelog, body: 'Метка «только чтение».', data: { kind: 'feat' } });
  const term = await entry({ kind: 'term', title: T.term, data: { definition: 'Ненавязчивая метка участника ro в шапке журнала.' } });
  // явная связь insight → термин: «удалить» во «Связях» — действие записи (M7.7)
  // токеном владельца, как и остальные записи (аудит 3: токен администратора чужих записей не видит)
  await api('POST', 'edges', { src: `e:${insight.id}`, type: 'relates_to', dst: `e:${term.id}` });
  await entry({ kind: 'release', title: 'Релиз 0.0.1', body: 'Первый.', data: { version: '0.0.1' } });
  return { guid, note: note.id, insight: insight.id, task: task.id, question: question.id, idea: idea.id, term: term.id };
}

/** Участник решения `guid` с режимом `access`: одобрение, пароль, вход со сменой пароля; `page` —
 * страница администратора (его CSRF). Возвращает id и состояние сессии участника (cookie). */
async function participant(browser: Browser, page: Page, guid: string, access: 'ro' | 'rw') {
  const me = (await (await page.request.get(`${base()}api/v1/auth/me`)).json()) as { csrf: string };
  const admin = async <T>(method: string, path: string, data?: unknown) => {
    const r = await page.request.fetch(`${base()}api/v1/${path}`, { method, headers: { 'X-CSRF-Token': me.csrf }, data });
    if (!r.ok()) throw new Error(`${method} ${path}: HTTP ${r.status()} ${await r.text()}`);
    return (r.status() === 204 ? undefined : await r.json()) as T;
  };
  const name = `e2e-readonly-${access}-${Date.now().toString(36)}`;
  const pass = ['e2e', 'readonly', 'pass', '1'].join('-');
  const pass2 = ['e2e', 'readonly', 'pass', '2'].join('-');
  const u = await admin<{ user: { id: string }; token: { plaintext: string } }>('POST', 'admin/users', { name });
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  const req = await ctx.request.post(`${base()}api/v1/solutions`, {
    headers: { Authorization: `Bearer ${u.token.plaintext}` },
    data: { agent_solution_id: guid, name: SOLUTION },
  });
  expect(req.status()).toBe(202);
  await admin('POST', `solutions/${guid}/access/${u.user.id}/approve`, { access });
  await admin('POST', `admin/users/${u.user.id}/password`, { password: pass });
  // лимит входа общий у спек прогона — вход и смена пароля с повтором при 429 (`login.ts`)
  await loginChangingPassword(ctx.request, base(), name, pass, pass2);
  const state = await ctx.storageState();
  await ctx.close();
  return { id: u.user.id, name, token: u.token.plaintext, state };
}

type Member = Awaited<ReturnType<typeof participant>>;

/** Ошибки JS и неожиданные HTTP-ответы страницы. */
function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected = r.status() === 404 && path.endsWith('/favicon.ico');
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

const main = (p: Page) => p.locator('main');
const btn = (p: Page, name: string) => main(p).getByRole('button', { name, exact: true });
const group = (p: Page, name: string) => main(p).getByRole('group', { name, exact: true });
const tree = (p: Page) => p.locator('nav[aria-label="Дерево заметок"]');

/** Страница пространства: адрес, признак готовности, действия записи и (у `ro`) строки чтения. */
interface Check {
  id: string;
  path: (user: string, s: Seed) => string;
  ready: (p: Page) => Locator;
  writes: (p: Page) => Locator[];
  /** Что видит участник `ro` вместо действий. */
  readOnly?: (p: Page) => Locator[];
}

const CHECKS: Check[] = [
  {
    id: 'note',
    path: (u, s) => `#/u/${u}/s/${s.guid}/n/${s.note}`,
    ready: (p) => main(p).locator('.doc'),
    writes: (p) => [btn(p, 'Править')],
    // «Экспорт…» заметки (M8.6) — чтение: и у `ro`
    readOnly: (p) => [main(p).getByTestId('read-only'), btn(p, 'Экспорт…')],
  },
  {
    id: 'insights',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/insights/${s.insight}`,
    ready: (p) => main(p).getByRole('article', { name: 'Карточка insight' }).getByRole('heading', { name: T.insight }),
    writes: (p) => [
      btn(p, 'Новый insight'),
      btn(p, 'Корзина'),
      group(p, 'Действия с записью'),
      btn(p, 'Заменить'),
      btn(p, 'Пересмотреть'),
      btn(p, 'Сменить статус надёжности'),
      btn(p, 'Триггеры'),
      // M7.7 (§13.3): «Дописать», «Связать с…», «удалить» у явной связи
      btn(p, 'Дописать'),
      btn(p, 'Связать с…'),
      main(p).getByRole('button', { name: /^Удалить связь/ }),
      btn(p, 'Править ADR'),
      btn(p, 'Отозвать'),
      btn(p, 'Удалить'),
    ],
    // оценка и «Связи» — чтение
    readOnly: (p) => [btn(p, 'Полезно'), btn(p, 'Бесполезно'), main(p).getByRole('heading', { name: 'Связи' })],
  },
  {
    id: 'tasks',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/tasks/${s.task}`,
    ready: (p) => main(p).getByRole('article', { name: 'Карточка задачи' }).getByRole('heading', { name: T.task }),
    writes: (p) => [
      btn(p, 'Новая задача'),
      btn(p, 'Корзина'),
      group(p, 'Смена статуса'),
      group(p, 'Правка задачи'),
      main(p).getByLabel('Следующий шаг', { exact: true }),
    ],
    readOnly: (p) => [main(p).getByText('Следующий шаг: открыть журналы')],
  },
  {
    id: 'questions',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/questions/${s.question}`,
    ready: (p) => main(p).getByRole('heading', { name: T.question }),
    writes: (p) => [
      btn(p, 'Корзина'),
      group(p, 'Варианты ответа'),
      btn(p, 'Ответить'),
      btn(p, `Изменить «${T.question}»`),
      btn(p, `Удалить «${T.question}»`),
    ],
    readOnly: (p) => [main(p).getByText('Варианты: шапка · карточка')],
  },
  {
    id: 'ideas',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/ideas/${s.idea}`,
    ready: (p) => main(p).getByRole('article', { name: 'Карточка идеи' }).getByRole('heading', { name: T.idea }),
    writes: (p) => [btn(p, 'Новая идея'), btn(p, 'Корзина'), group(p, 'Решение по идее')],
  },
  {
    id: 'changelog',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/changelog`,
    ready: (p) => main(p).getByRole('feed', { name: 'Лента changelog' }).getByRole('heading', { name: T.changelog }),
    writes: (p) => [btn(p, 'Корзина'), btn(p, `Изменить «${T.changelog}»`), btn(p, `Удалить «${T.changelog}»`)],
  },
  {
    id: 'glossary',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/glossary/${s.term}`,
    ready: (p) => main(p).getByRole('article', { name: 'Карточка термина' }).getByRole('heading', { name: T.term }),
    writes: (p) => [btn(p, 'Новый термин'), btn(p, 'Корзина'), group(p, 'Действия с термином')],
  },
  {
    id: 'releases',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/releases`,
    ready: (p) => main(p).getByRole('heading', { name: 'Релиз 0.0.1' }),
    writes: (p) => [btn(p, 'Корзина'), btn(p, 'Изменить'), btn(p, 'Удалить')],
  },
  {
    id: 'vault',
    path: (u, s) => `#/u/${u}/s/${s.guid}/j/vault`,
    ready: (p) => main(p).getByText('Значения скрыты.', { exact: false }),
    writes: (p) => [btn(p, 'Новая запись')],
  },
];

async function open(p: Page, c: Check, user: string, s: Seed) {
  await p.goto(`${base()}${c.path(user, s)}`);
  await expect(c.ready(p)).toBeVisible();
}

/** Метка шапки журнала участника `ro`. */
const roTag = (p: Page) => main(p).locator('.journal-head').getByTestId('read-only');

let seed: Seed;
let ro: Member;
let rw: Member;
test.beforeAll(async ({ browser }) => {
  // решение и два участника — один раз на файл: вход ограничен 5 попытками в минуту на IP
  test.setTimeout(150_000);
  seed = await seedSolution();
  const ac = await browser.newContext({ storageState: ADMIN_STATE });
  try {
    const ap = await ac.newPage();
    ro = await participant(browser, ap, seed.guid, 'ro');
    rw = await participant(browser, ap, seed.guid, 'rw');
  } finally {
    await ac.close();
  }
});

test('readonly_member_sees_no_write_actions', async ({ browser }) => {
  test.setTimeout(120_000);
  const ctx = await browser.newContext({ storageState: ro.state });
  try {
    const p = await ctx.newPage();
    const problems = watch(p);
    for (const c of CHECKS) {
      await test.step(c.id, async () => {
        await open(p, c, ro.id, seed);
        for (const w of c.writes(p)) await expect(w, `${c.id}: действие записи у ro`).toHaveCount(0);
        for (const r of c.readOnly?.(p) ?? []) await expect(r, `${c.id}: чтение у ro`).toBeVisible();
        if (c.id === 'note') {
          // строка заметки и подсказка — у кого просить запись
          await expect(main(p).getByTestId('read-only')).toHaveText('Только чтение: доступ выдан владельцем решения');
          await expect(main(p).getByTestId('read-only')).toHaveAttribute('title', HINT);
          // дерево: у пространства — только «Экспорт (.zip)», у заметки — только «Экспорт…» (M8.6)
          await expect(tree(p).getByRole('link', { name: NOTE })).toBeVisible();
          await tree(p).getByRole('button', { name: `Действия: ${SOLUTION}`, exact: true }).click();
          await expect(p.getByRole('menu').getByRole('menuitem')).toHaveText(['Экспорт (.zip)']);
          await p.keyboard.press('Escape');
          await expect(p.getByRole('menu')).toHaveCount(0);
          await tree(p).getByRole('button', { name: `Действия: ${NOTE}`, exact: true }).click();
          await expect(p.getByRole('menu').getByRole('menuitem')).toHaveText(['Экспорт…']);
          await p.keyboard.press('Escape');
          await expect(p.getByRole('menu')).toHaveCount(0);
          // история — просмотр без отката
          await main(p).getByRole('tab', { name: 'История' }).click();
          await expect(main(p).getByRole('radio', { name: 'А: ревизия 1' })).toBeVisible();
          await expect(btn(p, 'Откатить к этой')).toHaveCount(0);
        } else {
          await expect(roTag(p)).toHaveText('только чтение · владелец admin');
          await expect(roTag(p)).toHaveAttribute('title', HINT);
        }
      });
    }
    // «Предложения» — служебные данные своей базы: решений по чужому решению нет
    await p.goto(`${base()}#/proposals`);
    await expect(main(p).getByRole('heading', { name: 'Предложения', exact: true })).toBeVisible();
    for (const name of ['Принять', 'Применить', 'Отклонить']) await expect(btn(p, name)).toHaveCount(0);
    // M7.7 (§13.3): карточка уборки о записи пространства «только чтение» (подстановка: настоящих
    // предложений по чужому решению у участника нет) — без кнопок решения и действий записи
    const mine = (await (await p.request.get(`${base()}api/v1/spaces`)).json()) as { spaces: { id: string; agent_solution_id: string | null }[] };
    const shared = mine.spaces.find((x) => x.agent_solution_id === seed.guid)!.id;
    const c0 = tidyRetractCard();
    const roCard = {
      ...c0,
      records: c0.records.map((r) => ({ ...r, space: shared })),
      record_facts: c0.record_facts.map((f) => ({ ...f, space: shared })),
    };
    await p.route(/\/api\/v1\/proposals(\?.*)?$/, (r) =>
      r.request().method() === 'GET' ? r.fulfill({ json: { proposals: [roCard] } }) : r.fallback(),
    );
    await p.route(/\/api\/v1\/proposals\/(?:o%3A|o:)?01KQ00000000000000000E2ET2$/, (r) =>
      r.request().method() === 'GET' ? r.fulfill({ json: roCard }) : r.fallback(),
    );
    await p.goto(`${base()}#/proposals/${TIDY_RETRACT}`);
    const tidyCard = main(p).getByRole('article', { name: 'Карточка предложения уборки' });
    await expect(tidyCard.getByRole('button', { name: 'Открыть запись', exact: true })).toBeVisible();
    for (const name of ['Отозвать приём', 'Запись верна', 'Дописать', 'Связать с…', 'Сменить надёжность', 'Триггеры', 'уточняет']) {
      await expect(tidyCard.getByRole('button', { name, exact: true }), `«Предложения»: ${name} у ro`).toHaveCount(0);
    }
    await expect(tidyCard.getByRole('group', { name: 'Решение по предложению' })).toHaveCount(0);
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    await ctx.close();
  }
});

test('readonly_rw_member_and_owner_see_write_actions', async ({ page, browser }) => {
  test.setTimeout(120_000);
  const ctx = await browser.newContext({ storageState: rw.state });
  try {
    const p = await ctx.newPage();
    const problems = watch(p);
    for (const c of CHECKS) {
      await test.step(`rw ${c.id}`, async () => {
        await open(p, c, rw.id, seed);
        for (const w of c.writes(p)) await expect(w.first(), `${c.id}: действие записи у rw`).toBeVisible();
        await expect(main(p).getByTestId('read-only')).toHaveCount(0);
      });
    }
    await open(p, CHECKS[0], rw.id, seed);
    await main(p).getByRole('tab', { name: 'История' }).click();
    await expect(btn(p, 'Откатить к этой')).toBeVisible();
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    await ctx.close();
  }

  // владелец решения (администратор — своё решение) и администратор от имени участника `ro`
  const problems = watch(page);
  const owner = (await pageCtx(page)).user;
  for (const c of CHECKS) {
    await test.step(`owner ${c.id}`, async () => {
      await open(page, c, owner, seed);
      for (const w of c.writes(page)) await expect(w.first(), `${c.id}: действие записи у владельца`).toBeVisible();
      await expect(main(page).getByTestId('read-only')).toHaveCount(0);
    });
  }
  const insights = CHECKS.find((c) => c.id === 'insights')!;
  await open(page, insights, ro.id, seed);
  for (const w of insights.writes(page)) await expect(w.first(), 'администратор от имени ro').toBeVisible();
  await expect(main(page).locator('.journal-head')).toContainText('участник ro · владелец admin');
  await expect(roTag(page)).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('readonly_member_snapshots', async ({ browser }) => {
  // снимки участника `ro` в трёх ширинах: телефон (касание), планшет, компьютер; вбок не прокручивается
  test.setTimeout(120_000);
  const widths: { name: 'phone' | 'tablet' | 'desktop'; touch: boolean }[] = [
    { name: 'phone', touch: true },
    { name: 'tablet', touch: false },
    { name: 'desktop', touch: false },
  ];
  for (const w of widths) {
    const ctx: BrowserContext = await browser.newContext({ storageState: ro.state, viewport: VIEWPORTS[w.name], ...(w.touch ? touch : {}) });
    try {
      const p = await ctx.newPage();
      const problems = watch(p);
      for (const id of ['note', 'insights', 'tasks', 'questions']) {
        const c = CHECKS.find((x) => x.id === id)!;
        await open(p, c, ro.id, seed);
        for (const x of c.writes(p)) await expect(x, `${id} ${w.name}`).toHaveCount(0);
        expect(await noHorizontalScroll(p), `${id} ${w.name}: прокрутка вбок`).toBe(true);
        await p.screenshot({ path: `${screens}${id}-${w.name}.png`, fullPage: true });
      }
      expect(problems, problems.join('\n')).toEqual([]);
    } finally {
      await ctx.close();
    }
  }
});

/** Владелец решения — пользователь (не администратор) со своей сессией «Моих решений». */
async function solutionOwner(browser: Browser) {
  const state = await userSession(browser);
  const ctx = await browser.newContext({ storageState: state });
  try {
    const me = (await (await ctx.request.get(`${base()}api/v1/auth/me`)).json()) as { user_id: string; name: string; csrf: string };
    const t = await ctx.request.post(`${base()}api/v1/auth/tokens`, {
      headers: { 'X-CSRF-Token': me.csrf },
      data: { name: `e2e-mode-owner-${Date.now().toString(36)}`, access: 'rw' },
    });
    expect(t.ok(), `auth/tokens: HTTP ${t.status()}`).toBe(true);
    return { id: me.user_id, name: me.name, csrf: me.csrf, state, token: ((await t.json()) as { plaintext: string }).plaintext };
  } finally {
    await ctx.close();
  }
}

/** Запрос доступа участника к решению `guid` его токеном: 202 — ждёт решения владельца. */
async function requestAccess(m: Member, guid: string, name: string) {
  const r = await fetch(`${base()}api/v1/solutions`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${m.token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ agent_solution_id: guid, name }),
  });
  expect(r.status, `запрос доступа ${m.name}`).toBe(202);
}

const MODE_SOLUTION = 'Смена режима E2E';

test('readonly_owner_switches_member_mode', async ({ browser }) => {
  // владелец в «Моих решениях» одобряет участника с записью и меняет режим rw → ro → rw окном
  // (одно предложение, фокус — на «Отмена», Enter ничего не меняет); участник в своей сессии
  // после `ro` не видит действий записи (страницы — переходом в приложении: реестр прав
  // перечитывается при следующем открытии), после `rw` — снова видит
  test.setTimeout(240_000);
  const owner = await solutionOwner(browser);
  const s = await seedSolution(owner.token, MODE_SOLUTION);
  await requestAccess(rw, s.guid, MODE_SOLUTION);
  const oc = await browser.newContext({ storageState: owner.state });
  const mc = await browser.newContext({ storageState: rw.state });
  try {
    const op = await oc.newPage();
    const mp = await mc.newPage();
    const problems = [watch(op), watch(mp)];
    const notice = op.getByTestId('solutions-notice');
    await op.goto(`${base()}#/my/solutions`);
    await expect(main(op).getByRole('heading', { level: 2, name: 'Мои решения' })).toBeVisible();
    await op.locator(`tr[data-solution="${s.guid}"]`).getByRole('button', { name: 'Доступ' }).click();
    const m = op.locator(`tr[data-member="${rw.name}"]`);
    const mode = m.getByTestId('member-access');
    await expect(mode).toHaveText('—');
    await m.getByRole('button', { name: 'Одобрить с записью', exact: true }).click();
    await expect(mode).toHaveText('запись');
    await expect(notice).toHaveText(`Доступ пользователя «${rw.name}» к решению «${MODE_SOLUTION}» одобрен (запись).`);

    const insights = CHECKS.find((c) => c.id === 'insights')!;
    await open(mp, insights, rw.id, s);
    for (const w of insights.writes(mp)) await expect(w.first(), 'rw до смены режима').toBeVisible();

    // rw → ro: строка последствий — под кнопкой (и её описание), окно — одно предложение
    const toRo = m.getByRole('button', { name: 'Сделать «только чтение»', exact: true });
    await expect(toRo).toHaveAccessibleDescription('Сможет только читать и искать');
    await expect(m.getByText('Сможет только читать и искать', { exact: true })).toBeVisible();
    const dRo = op.getByRole('dialog', { name: 'Сделать «только чтение»?', exact: true });
    await toRo.click();
    await expect(dRo).toContainText(`Участник «${rw.name}» в решении «${MODE_SOLUTION}» сможет только читать.`);
    await expect(dRo.getByRole('button', { name: 'Отмена', exact: true })).toBeFocused();
    await op.keyboard.press('Enter');
    await expect(dRo).toBeHidden();
    await expect(mode).toHaveText('запись');
    await toRo.click();
    await dRo.getByRole('button', { name: 'Сделать «только чтение»', exact: true }).click();
    await expect(dRo).toBeHidden();
    await expect(mode).toHaveText('только чтение');
    await expect(notice).toHaveText(`Участник «${rw.name}» в решении «${MODE_SOLUTION}» теперь может только читать.`);
    await expect(notice).toBeFocused();
    const toRw = m.getByRole('button', { name: 'Разрешить запись', exact: true });
    await expect(toRw).toHaveAccessibleDescription('Сможет править заметки и журналы');

    // участник: со следующего открытия (заметка — первой: она перечитывает пространства) — без
    // действий записи, метка «только чтение · владелец <имя>»
    for (const c of CHECKS) {
      await test.step(`ro ${c.id}`, async () => {
        await open(mp, c, rw.id, s);
        for (const w of c.writes(mp)) await expect(w, `${c.id}: действие записи после ro`).toHaveCount(0);
        for (const r of c.readOnly?.(mp) ?? []) await expect(r, `${c.id}: чтение после ro`).toBeVisible();
        if (c.id === 'note') return;
        await expect(roTag(mp)).toHaveText(`только чтение · владелец ${owner.name}`);
        // подсказка — словами кнопки владельца (решение 207)
        await expect(roTag(mp)).toHaveAttribute('title', `Только чтение: доступ выдан владельцем решения (${owner.name}). Чтобы писать, попросите владельца разрешить запись.`);
      });
    }

    // ro → rw
    const dRw = op.getByRole('dialog', { name: 'Разрешить запись?', exact: true });
    await toRw.click();
    await expect(dRw).toContainText(`Участник «${rw.name}» в решении «${MODE_SOLUTION}» сможет читать и править.`);
    await expect(dRw.getByRole('button', { name: 'Отмена', exact: true })).toBeFocused();
    await dRw.getByRole('button', { name: 'Разрешить запись', exact: true }).click();
    await expect(dRw).toBeHidden();
    await expect(mode).toHaveText('запись');
    await expect(notice).toHaveText(`Участник «${rw.name}» в решении «${MODE_SOLUTION}» теперь может читать и править.`);
    await expect(toRo).toBeVisible();

    for (const c of CHECKS) {
      await test.step(`rw ${c.id}`, async () => {
        await open(mp, c, rw.id, s);
        for (const w of c.writes(mp)) await expect(w.first(), `${c.id}: действие записи после rw`).toBeVisible();
        await expect(main(mp).getByTestId('read-only')).toHaveCount(0);
      });
    }
    const all = problems.flat();
    expect(all, all.join('\n')).toEqual([]);
  } finally {
    await oc.close();
    await mc.close();
  }

  // снимки «Моих решений» владельца: одобренный участник (смена режима, «Отозвать») и ожидающий
  // запрос («Одобрить с записью», «Одобрить только чтение») — телефон (касание), планшет, компьютер
  await requestAccess(ro, s.guid, MODE_SOLUTION);
  const widths: { name: 'phone' | 'tablet' | 'desktop'; touch: boolean }[] = [
    { name: 'phone', touch: true },
    { name: 'tablet', touch: false },
    { name: 'desktop', touch: false },
  ];
  for (const w of widths) {
    const ctx = await browser.newContext({ storageState: owner.state, viewport: VIEWPORTS[w.name], ...(w.touch ? touch : {}) });
    try {
      const p = await ctx.newPage();
      const problems = watch(p);
      await p.goto(`${base()}#/my/solutions`);
      await p.locator(`tr[data-solution="${s.guid}"]`).getByRole('button', { name: 'Доступ' }).click();
      const toRo = p.locator(`tr[data-member="${rw.name}"]`).getByRole('button', { name: 'Сделать «только чтение»', exact: true });
      await expect(toRo).toBeVisible();
      await expect(p.locator(`tr[data-member="${ro.name}"]`).getByRole('button', { name: 'Одобрить только чтение', exact: true })).toBeVisible();
      // кнопки — в одну строку (подпись не переносится внутри кнопки)
      const box = (await toRo.boundingBox())!;
      expect(box.height, `мои решения ${w.name}: кнопка в одну строку`).toBeLessThan(50);
      // на телефоне таблица прокручивается в обёртке — действия участника на виду, как у человека
      await toRo.scrollIntoViewIfNeeded();
      expect(await noHorizontalScroll(p), `мои решения ${w.name}: прокрутка вбок`).toBe(true);
      await p.screenshot({ path: `${screens}my-solutions-${w.name}.png`, fullPage: true });
      expect(problems, problems.join('\n')).toEqual([]);
    } finally {
      await ctx.close();
    }
  }

  // устаревшая страница (решение 206): участника отозвали в другой вкладке — смена режима не
  // возвращает ему доступ (`approve` у отозванного одобрил бы снова), ошибка — в окне
  const sc = await browser.newContext({ storageState: owner.state });
  try {
    const p = await sc.newPage();
    const problems = watch(p);
    await p.goto(`${base()}#/my/solutions`);
    await p.locator(`tr[data-solution="${s.guid}"]`).getByRole('button', { name: 'Доступ' }).click();
    const m = p.locator(`tr[data-member="${rw.name}"]`);
    const toRo = m.getByRole('button', { name: 'Сделать «только чтение»', exact: true });
    await expect(toRo).toBeVisible();
    const r = await p.request.post(`${base()}api/v1/solutions/${s.guid}/access/${rw.id}/revoke`, { headers: { 'X-CSRF-Token': owner.csrf } });
    expect(r.ok(), `revoke: HTTP ${r.status()}`).toBe(true);
    await toRo.click();
    const d = p.getByRole('dialog', { name: 'Сделать «только чтение»?', exact: true });
    await d.getByRole('button', { name: 'Сделать «только чтение»', exact: true }).click();
    await expect(d.getByRole('alert')).toContainText(`Участник «${rw.name}» уже отозван — режим не изменён.`);
    await expect(m).toContainText('отозван');
    const acc = (await (await p.request.get(`${base()}api/v1/solutions/${s.guid}/access`)).json()) as { members: { user_id: string; state: string }[] };
    expect(acc.members.find((x) => x.user_id === rw.id)?.state).toBe('revoked');
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    await sc.close();
  }
});
