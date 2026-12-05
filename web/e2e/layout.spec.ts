// Аудит вёрстки WebUI (M7.7, спецификация §13.1, решение 178): каждая страница маршрутизатора
// (`web/src/lib/router.ts` — все маршруты, включая администрирование; адреса — общий обход `PAGES`
// mobile-pages.ts и свои ниже: журналы с открытой карточкой первой записи, сессия, «Предложения»
// обеих вкладок, вход) при ширинах 390, 768, 1024, 1280 и 1920:
// (а) у документа нет горизонтальной прокрутки;
// (б) ни один видимый элемент и ни одна строка текста не выходят по горизонтали за свою панель
//     (`.panel`, `main`, колонка списка журнала, карточка, окно) и за окно — кроме содержимого
//     контейнеров с собственной прокруткой или обрезкой (`overflow-x` не `visible`: `.table-wrap`,
//     `pre`, редактор, превью с многоточием); у карточки, окна и `main` со своей прокруткой — ещё и
//     без горизонтальной прокрутки внутри;
// (в) в раскладке `split` (`JournalSplit`) колонки списка и карточки не пересекаются;
// (г) M7.7 задача 1б (решение 222): граница элемента — ближайшая «рамка», а не только панель:
//     `FRAME` — карточка доски и строка списка (`article`, `li`, `[data-entry]`), карточка журнала
//     (`.card`), колонка доски (`.col`), чип (`.chip`, `.badge`), кнопка, панель и окно; текст и
//     элементы не выходят за свою рамку, рамки — за свою. Данные e2e с длинными неразрывными
//     строками (путь 60+ символов, ULID-ссылки, длинный URL — `seed-layout.ts`: решение «Вёрстка
//     E2E» с задачами, insight, changelog, идеей, вопросом; пользователь с длинным именем; уборка
//     с длинными заголовками ниже) — на страницах обхода во всех ширинах.
// Нарушение — строкой «имя · ширина: селектор — на N px»; снимки каждой страницы во всех ширинах —
// `.tmp/e2e/screens/layout/<имя>-<ширина>.png`, нарушения — там же в `issues.tsv` (для ревью глазами).
// Тест на ширину — один обход всех адресов (сессия администратора, затем пользователя, затем вход).
import { expect, test, type Browser, type Page } from '@playwright/test';
import { appendFileSync, mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { PAGES, env, pageCtx, userSession, type MobilePage, type PageCtx, type StorageState } from './mobile-pages';
import { IDEAS_GUID, SOLUTION_GUID } from './seed';
import { tidyRetractCard, useRealSpace } from './seed-internal';
import { LAYOUT_GUID, LONG_LOGIN, LONG_PATH, LONG_REF_K, LONG_URL } from './seed-layout';
import { ADMIN_STATE } from './session';
import { FIX_NOTES, ago, fixJob, fixView, routeUpdate } from './update-fixtures';
import { touch } from './viewports';

const base = () => env('E2E_BASE_URL');
const screens = fileURLToPath(new URL('../../.tmp/e2e/screens/layout/', import.meta.url));

/** Ширины аудита: телефон и планшет — с касанием. */
const WIDTHS = [
  { width: 390, height: 844, touch: true },
  { width: 768, height: 1024, touch: true },
  { width: 1024, height: 768, touch: false },
  { width: 1280, height: 800, touch: false },
  { width: 1920, height: 1080, touch: false },
] as const;

interface LayoutPage extends MobilePage {
  /** До перехода: подстановки `page.route`. */
  prepare?: (p: Page) => Promise<void>;
  /** После загрузки: открыть карточку (сбой — нарушение). */
  open?: (p: Page) => Promise<void>;
}

// ---- «Уборка» с длинными заголовками (снимок владельца 2026-11-28, решение 177) ----

const LONG_TITLES = [
  'CI рабочей ветки был красным 5 дней незамеченным: push без проверки результата, интеграционные тесты Linux',
  'Страж HTTP-клиента по исходникам неполон: reqwest::Client::default() и обёртки clients_with_timeout не ловятся',
  'Сопоставление robots.txt: динамика O(шаблон × путь) даёт ~0,5 с на запрос у пределов ввода и растёт линейно',
  'Hosts команд: getopt OpenSSH не переставляет опции, git `<транспорт>::<адрес>` разбирается отдельно',
  'ZAM /recall: Rules идут сверх budget_tokens у session_start и recovery (резерв ~1310 токенов) — к пределу хука 7500 байт',
  'Чекпоинты R1-C1 копировали .env и другие секретные файлы, не исключённые .gitignore — исправлено в D103 в R1-C2',
  // неразрывные слова (задача 1б): путь, ULID-ссылка, URL
  `Исследование ${LONG_PATH} (${LONG_REF_K}), источник ${LONG_URL}`,
];
const longId = (i: number) => `o:01KQ00000000000000000E2EL${i}`;

/** Карточки «возможно устарело» с длинными заголовками записей (форма — `tidyRetractCard`). */
function longCards() {
  return LONG_TITLES.map((title, i) => {
    const c = tidyRetractCard();
    const rec = { ...c.records[0], ref: `i:01KQ00000000000000000E2EM${i}`, title, l1: `${title}.` };
    return { ...c, id: longId(i), records: [rec], targets: [{ target: rec.ref, rev: 2 }], op: { op: 'retract', target: rec.ref } };
  });
}

async function routeLongTidy(page: Page): Promise<void> {
  await useRealSpace(page);
  const cards = longCards();
  await page.route(/\/api\/v1\/proposals(\?.*)?$/, (r) => {
    const u = new URL(r.request().url());
    if (r.request().method() !== 'GET' || u.searchParams.get('type') !== 'tidy') return r.fallback();
    return r.fulfill({ json: { proposals: cards.map(({ sources: _s, ...c }) => c) } });
  });
  await page.route(/\/api\/v1\/proposals\/(?:o%3A|o:)?01KQ00000000000000000E2EL(\d)$/, (r) => {
    const i = Number(/E2EL(\d)$/.exec(new URL(r.request().url()).pathname)![1]);
    return r.request().method() === 'GET' ? r.fulfill({ json: cards[i] }) : r.fallback();
  });
  await page.route(/\/api\/v1\/proposals\/counts$/, (r) =>
    r.request().method() === 'GET' ? r.fulfill({ json: { rules: 1, tidy: cards.length } }) : r.fallback(),
  );
}

// ---- «Обновление» с длинными чужими значениями (M8.9 §7) ----

/** Имена машин, версии и платформы клиентов приходят без входа (заголовки любого запроса): имя —
 * до 128 символов без пробелов; текст выпуска и причина — с длинными неразрывными строками. */
async function routeLongUpdate(page: Page): Promise<void> {
  const view = fixView();
  await routeUpdate(page, () => ({
    ...view,
    current: `0.0.33-m8.9.${'9'.repeat(40)}`,
    mode: {
      kind: 'systemd',
      service: `zam-server-${'s'.repeat(60)}`,
      can_apply: false,
      reason: `служба systemd без помощника обновления: выполните один раз sudo zam-server service install --config /etc/${LONG_PATH}`,
    },
    check: { ...view.check, error: `запрос к GitHub не удался: ${LONG_URL}` },
    available: { ...view.available!, notes: `${FIX_NOTES}\n\n${LONG_URL}\n${LONG_PATH}\n${'x'.repeat(300)}`, asset: { name: `zam-server-${LONG_PATH}.tar.gz`, size: 104_857_600 } },
    newer_without_asset: `0.1.0-${'r'.repeat(60)}`,
    job: fixJob('downloading', { message: LONG_PATH }),
    clients: [
      { machine: 'M'.repeat(128), version: `0.0.32-m8.8.3.${'7'.repeat(40)}`, platform: `windows-x64-${'p'.repeat(20)}`, last_seen: ago(5) },
      { machine: `${LONG_LOGIN}-${LONG_PATH}`.slice(0, 128), version: '0.0.33-m8.9', platform: 'linux-x64', last_seen: ago(60 * 26) },
      { machine: 'без имени', version: '0.0.32-m8.8.3', platform: 'linux-x64', last_seen: ago(3) },
    ],
  }));
}

// ---- журналы с открытой карточкой первой записи ----

/** Вид записи журнала (`GET …/entries?kind=`); «Код» и Vault — без записи в адресе по виду. */
const KIND: Record<string, string> = {
  changelog: 'changelog',
  releases: 'release',
  reports: 'report',
  insights: 'insight',
  glossary: 'term',
  tasks: 'task',
  ideas: 'idea',
  questions: 'question',
};
const SOLUTION_CARDS = ['changelog', 'releases', 'reports', 'insights', 'glossary', 'tasks', 'ideas', 'questions'];
const KNOWLEDGE_CARDS = ['insights', 'glossary', 'tasks', 'ideas', 'questions'];

/** Первая запись вида в пространстве (токен администратора) или `null`. */
const firstIds = new Map<string, string | null>();
async function firstEntry(space: string, kind: string): Promise<string | null> {
  const key = `${space}/${kind}`;
  if (!firstIds.has(key)) {
    const r = await fetch(`${base()}api/v1/spaces/${encodeURIComponent(space)}/entries?kind=${kind}&limit=1`, {
      headers: { Authorization: `Bearer ${env('E2E_ADMIN_TOKEN')}` },
    });
    const items = r.ok ? ((await r.json()) as { items: { id: string }[] }).items : [];
    firstIds.set(key, items[0]?.id ?? null);
  }
  return firstIds.get(key)!;
}

async function cardPages(): Promise<LayoutPage[]> {
  const out: LayoutPage[] = [];
  const add = async (label: string, space: string, j: string) => {
    const id = await firstEntry(space, KIND[j]);
    if (id) out.push({ name: `${label}-${j}-карточка`, path: (c) => `#/u/${c.user}/s/${space}/j/${j}/${id}` });
  };
  for (const j of SOLUTION_CARDS) await add('решение', SOLUTION_GUID, j);
  for (const j of KNOWLEDGE_CARDS) await add('knowledge', 'knowledge', j);
  // решение «Идеи E2E» (`seedIdeas`): идеи и вопросы по ним
  for (const j of ['ideas', 'questions']) await add('идеи', IDEAS_GUID, j);
  // решение «Вёрстка E2E» (`seed-layout.ts`): длинные неразрывные строки
  for (const j of LAYOUT_JOURNALS) await add('вёрстка', LAYOUT_GUID, j);
  return out;
}

/** Доска на узкой области — вкладки статусов (по умолчанию «В работе»): общая задача — в «Открыт». */
async function openTab(p: Page): Promise<void> {
  const tab = p.getByRole('tab', { name: /^Открыт/ });
  if (await tab.isVisible()) await tab.click();
}

/** Журналы решения «Вёрстка E2E» с записями (`seed-layout.ts`). */
const LAYOUT_JOURNALS = ['tasks', 'insights', 'changelog', 'ideas', 'questions'];

/** Адреса сверх общего обхода: «Предложения» (обе вкладки, карточка уборки), сессия, карта кода,
 * журналы «Вёрстки E2E» (доска — и с раскрытыми подзадачами общей задачи). */
const EXTRA: LayoutPage[] = [
  ...LAYOUT_JOURNALS.map((j) => ({ name: `вёрстка-${j}`, path: (c: PageCtx) => `#/u/${c.user}/s/${LAYOUT_GUID}/j/${j}` })),
  {
    name: 'вёрстка-подзадачи',
    path: (c) => `#/u/${c.user}/s/${LAYOUT_GUID}/j/tasks`,
    open: async (p) => {
      await openTab(p);
      await p.getByRole('button', { name: /^Подзадачи: M8/ }).first().click();
      await expect(p.locator('.subtasks li').first()).toBeVisible();
    },
  },
  {
    name: 'вёрстка-общая-задача',
    path: (c) => `#/u/${c.user}/s/${LAYOUT_GUID}/j/tasks`,
    open: async (p) => {
      await openTab(p);
      await p.locator('[data-task] button.title', { hasText: /^M8 «Другие агенты»/ }).first().click();
      await expect(p.getByRole('article', { name: 'Карточка задачи' })).toBeVisible();
    },
  },
  { name: 'предложения', path: () => '#/proposals' },
  { name: 'предложения-уборка', path: () => `#/proposals/${longId(0)}`, prepare: routeLongTidy },
  { name: 'предложения-уборка-список', path: () => '#/proposals', prepare: routeLongTidy, tabs: ['Уборка'] },
  // M8.9 §7: «Обновление» — доступная версия с раскрытым текстом выпуска, ход задачи, режим без
  // кнопки с причиной и клиенты с длинными чужими значениями (подмена ответа `GET /admin/update`)
  {
    name: 'обновление-длинное',
    path: () => '#/admin/update',
    prepare: routeLongUpdate,
    open: async (p) => {
      await p.getByTestId('update-available').locator('summary').click();
      await expect(p.getByTestId('update-notes')).toBeVisible();
    },
  },
  {
    name: 'сессия',
    path: () => '#/sessions',
    open: async (p) => {
      const row = p.locator('tr[data-session] button').first();
      if (await row.count()) await row.click();
    },
  },
  {
    name: 'решение-code-карточка',
    path: (c) => `#/u/${c.user}/s/${c.solution}/j/code`,
    open: async (p) => {
      const a = p.locator('main a[href*="/j/code/"]').first();
      if (await a.count()) await a.click();
    },
  },
];

// ---- проверка ----

/**
 * Нарушения вёрстки открытой страницы (в браузере): горизонтальная прокрутка документа, элементы и
 * строки текста за своей панелью или окном, прокрутка вбок внутри карточки или окна, пересечение
 * колонок `split`. Строка — «селектор — что и на сколько px».
 */
function auditLayout(): string[] {
  const out: string[] = [];
  const de = document.documentElement;
  const vw = Math.min(window.innerWidth, de.clientWidth);
  if (de.scrollWidth > vw + 0.5) out.push(`документ: горизонтальная прокрутка на ${Math.round(de.scrollWidth - vw)} px`);
  // панели со своей прокруткой по вертикали: граница содержимого, а не «своя прокрутка»
  const CARD = 'main, .jsplit-detail, [role="dialog"], [role="alertdialog"]';
  // (г) рамки: карточки и строки списков, колонки доски, чипы, кнопки — ближайшая из них граница
  const FRAME = 'article, li, [data-entry], .card, .col, .chip, .badge, button';
  const PANEL = `.panel, .jsplit-list, ${FRAME}, ${CARD}`;
  const styles = new Map<Element, CSSStyleDeclaration>();
  const cs = (e: Element) => {
    let s = styles.get(e);
    if (!s) styles.set(e, (s = getComputedStyle(e)));
    return s;
  };
  const name = (e: Element): string => {
    const cls = typeof e.className === 'string' ? e.className.trim().split(/\s+/).filter((c) => c && !c.startsWith('svelte-')).slice(0, 3) : [];
    const data = [...e.attributes].find((a) => a.name.startsWith('data-'));
    return `${e.tagName.toLowerCase()}${e.id ? `#${e.id}` : ''}${cls.map((c) => `.${c}`).join('')}${data ? `[${data.name}]` : ''}`;
  };
  const where = (e: Element): string => {
    const p = e.parentElement;
    return p && p !== document.body ? `${name(p)} > ${name(e)}` : name(e);
  };
  /** Панель (граница) элемента, начиная с `from`; `'own'` — в своей прокрутке или обрезке (не
   * проверяется); `null` — вне панелей (граница — окно). Абсолютный элемент обрезает только его
   * содержащий блок (позиционированный предок), а не прокрутка между ними. */
  const panelOf = (from: Element | null, abs: boolean): Element | 'own' | null => {
    for (let p = from; p && p !== de; p = p.parentElement) {
      const s = cs(p);
      if (abs && s.position === 'static') continue;
      if (s.position === 'fixed' || p.matches(CARD)) return p;
      if (s.overflowX !== 'visible') return 'own';
      if (p.matches(PANEL)) return p;
      abs = s.position === 'absolute';
    }
    return null;
  };
  // видим: не `visibility: hidden`, не в закрытом `<details>` (содержимое — `content-visibility:
  // hidden`, рамки у него прежние, а на экране его нет) и не под `inert`
  const visible = (e: Element) =>
    e.checkVisibility({ visibilityProperty: true, contentVisibilityAuto: true }) && !e.closest('[inert]');
  /** Граница панели: рамка (`border-box`); у `main` рамки нет — граница его содержимого (без
   * отступов): вылезшее в отступ `main` на телефоне упирается в край экрана. */
  const over = (r: { left: number; right: number }, b: Element | null): number => {
    if (!b) return Math.max(r.right - vw, -r.left);
    const br = b.getBoundingClientRect();
    const pad = b.matches('main') ? [parseFloat(cs(b).paddingLeft) || 0, parseFloat(cs(b).paddingRight) || 0] : [0, 0];
    return Math.max(r.right - (br.right - pad[1]), br.left + pad[0] - r.left);
  };
  const bad = new Set<Element>();
  for (const e of document.body.querySelectorAll('*')) {
    const r = e.getBoundingClientRect();
    if (r.width <= 1 && r.height <= 1) continue;
    if (cs(e).position === 'fixed' || !visible(e)) continue;
    const pan = panelOf(e.parentElement, cs(e).position === 'absolute');
    if (pan === 'own') continue;
    const d = over(r, pan);
    if (d > 1) {
      bad.add(e);
      if (!(e.parentElement && bad.has(e.parentElement)))
        out.push(`${where(e)} — за рамку ${pan ? name(pan) : 'окна'} на ${Math.round(d)} px`);
    }
  }
  // строки текста: блок шире нельзя увидеть по рамке элемента (слово без переносов вылезает из неё)
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const p = n.parentElement;
    if (!p || !n.textContent?.trim() || bad.has(p) || ['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'TEXTAREA'].includes(p.tagName)) continue;
    if (!visible(p)) continue;
    const pan = panelOf(p, false);
    if (pan === 'own') continue;
    range.selectNodeContents(n);
    for (const r of range.getClientRects()) {
      if (r.width <= 1) continue;
      const d = over(r, pan);
      if (d > 1) {
        bad.add(p);
        out.push(`${where(p)} «${n.textContent.trim().slice(0, 40)}» — текст за рамку ${pan ? name(pan) : 'окна'} на ${Math.round(d)} px`);
        break;
      }
    }
  }
  // своя прокрутка карточки, окна и `main` — только по вертикали
  for (const c of document.querySelectorAll(CARD)) {
    if (!(c as HTMLElement).offsetParent && cs(c).position !== 'fixed') continue;
    if (cs(c).overflowX === 'visible') continue;
    const d = c.scrollWidth - c.clientWidth;
    if (d > 1) out.push(`${where(c)} — прокрутка вбок внутри на ${d} px`);
  }
  // (в) колонки `split` не пересекаются
  for (const g of document.querySelectorAll('.jsplit[data-layout="split"] > .jsplit-grid.open')) {
    const l = g.querySelector(':scope > .jsplit-list')?.getBoundingClientRect();
    const d = g.querySelector(':scope > .jsplit-detail')?.getBoundingClientRect();
    if (l && d && l.right > d.left + 0.5) out.push(`split: колонки списка и карточки пересекаются на ${Math.round(l.right - d.left)} px`);
  }
  return [...new Set(out)].slice(0, 12);
}

/** Страница догрузилась: нет «Загрузка…», сеть затихла, анимации закончились. */
async function settled(page: Page): Promise<void> {
  await expect(page.locator('main').getByText(/^Загрузка/)).toHaveCount(0, { timeout: 20_000 });
  await page.waitForLoadState('networkidle');
  await page.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running'));
}

async function visit(browser: Browser, w: (typeof WIDTHS)[number], state: string | StorageState, pages: LayoutPage[], issues: string[]) {
  const ctx = await browser.newContext({
    storageState: state,
    viewport: { width: w.width, height: w.height },
    ...(w.touch ? touch : { hasTouch: false, isMobile: false }),
  });
  const page = await ctx.newPage();
  page.setDefaultTimeout(10_000);
  const c: PageCtx = await pageCtx(page);
  const check = async (id: string) => {
    await settled(page);
    const found = await page.evaluate(auditLayout);
    for (const f of found) {
      issues.push(`${id} · ${w.width}: ${f}`);
      appendFileSync(`${screens}issues.tsv`, `${id}\t${w.width}\t${f}\n`);
    }
    // окно поверх страницы — снимок окна (при снимке во всю высоту страницы окно съезжает)
    const dialog = await page.locator('[role="dialog"]:visible').count();
    await page.screenshot({ path: `${screens}${id}-${w.width}.png`, fullPage: dialog === 0 });
  };
  for (const p of pages) {
    await page.goto('about:blank');
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await p.prepare?.(page);
    await page.goto(`${base()}${p.path(c)}`);
    await expect(page.getByRole('button', { name: 'Поиск', exact: true })).toBeVisible();
    if (p.open) {
      await settled(page);
      await p.open(page);
    }
    await check(p.name);
    for (const t of p.tabs ?? []) {
      await page.getByRole('tab', { name: new RegExp(`^${t}`) }).click();
      await check(`${p.name}-${t}`);
    }
    for (const b of p.buttons ?? []) {
      await page.getByRole('button', { name: b, exact: true }).first().click();
      await check(`${p.name}-${b}`);
    }
  }
  await ctx.close();
}

test('tidy_split_owner_case_1280', async ({ browser }) => {
  // снимок владельца 2026-11-28: «Предложения» → «Уборка» при 1280, карточка рядом со списком —
  // строки списка в своей колонке (не под карточкой, не за рамкой панели), карточка закрывается «✕»
  // и Esc, в том числе открытая по адресу после обновления страницы (адрес — заменой)
  const ctx = await browser.newContext({ storageState: ADMIN_STATE, viewport: { width: 1280, height: 800 }, hasTouch: false, isMobile: false });
  const page = await ctx.newPage();
  await routeLongTidy(page);
  await page.goto(`${base()}#/proposals/${longId(0)}`);
  await expect(page.locator('.jsplit')).toHaveAttribute('data-layout', 'split');
  const card = page.getByRole('article', { name: 'Карточка предложения уборки' });
  await expect(card.getByRole('heading', { level: 2 })).toBeFocused();
  await expect(page.locator('.plist > li')).toHaveCount(LONG_TITLES.length);
  await settled(page);
  const detail = (await page.locator('.jsplit-detail').boundingBox())!;
  for (const li of await page.locator('.plist > li').all()) {
    const b = (await li.boundingBox())!;
    expect(b.x + b.width, 'строка списка — левее карточки').toBeLessThanOrEqual(detail.x + 0.5);
  }
  expect(await page.evaluate(auditLayout)).toEqual([]);
  await page.screenshot({ path: `${screens}owner-tidy-split-1280.png` });

  const x = page.locator('.jsplit-detail').getByRole('button', { name: 'Закрыть', exact: true });
  await x.click();
  await expect(card).toHaveCount(0);
  await expect(page).toHaveURL(/#\/proposals$/);
  await expect(page.locator(`[data-proposal="${longId(0)}"] button.title`)).toBeFocused();

  // обновление страницы с записью в адресе: Esc закрывает, история не растёт
  await page.reload();
  await page.evaluate((h) => (location.hash = h), `#/proposals/${longId(1)}`);
  await page.reload();
  await expect(card.getByRole('heading', { level: 2 })).toBeFocused();
  const len = await page.evaluate(() => history.length);
  await page.keyboard.press('Escape');
  await expect(card).toHaveCount(0);
  await expect(page).toHaveURL(/#\/proposals$/);
  expect(await page.evaluate(() => history.length)).toBe(len);
  await expect(page.locator(`[data-proposal="${longId(1)}"] button.title`)).toBeFocused();
  await ctx.close();
});

test('board_long_words_owner_case_1140', async ({ browser }) => {
  // снимок владельца 2026-11-28 (задача 1б): доска «Задачи» ~1140 px, в «Дальше:» и заголовках —
  // пути, ULID-ссылки, URL; ряд «1/3 [полоса] Подзадачи ▸» — внутри карточки, «Дальше» — до 4
  // строк с многоточием и полным текстом в подсказке
  const ctx = await browser.newContext({ storageState: ADMIN_STATE, viewport: { width: 1140, height: 900 }, hasTouch: false, isMobile: false });
  const page = await ctx.newPage();
  const c = await pageCtx(page);
  await page.goto(`${base()}#/u/${c.user}/s/${LAYOUT_GUID}/j/tasks`);
  await expect(page.getByRole('button', { name: 'Поиск', exact: true })).toBeVisible();
  await settled(page);
  await openTab(page);
  const card = page.locator('article.task', { hasText: /^M8 «Другие агенты»/ }).first();
  await expect(card).toBeVisible();
  const cb = (await card.boundingBox())!;
  for (const part of [card.locator('.subs-bar'), card.locator('.next'), card.locator('button.title')]) {
    const b = (await part.boundingBox())!;
    expect(b.x + b.width, `${part} — в карточке`).toBeLessThanOrEqual(cb.x + cb.width + 0.5);
  }
  const fold = card.getByRole('button', { name: /^Подзадачи: M8/ });
  const fb = (await fold.boundingBox())!;
  expect(fb.x + fb.width, '«Подзадачи ▸» — в карточке').toBeLessThanOrEqual(cb.x + cb.width + 0.5);
  const next = card.locator('.next');
  expect(await next.getAttribute('title'), 'полный текст — в подсказке').toContain(LONG_URL);
  const lines = await next.evaluate((e) => e.getBoundingClientRect().height / parseFloat(getComputedStyle(e).lineHeight));
  expect(lines, '«Дальше» — не больше 4 строк').toBeLessThanOrEqual(4.05);
  expect(await page.evaluate(auditLayout)).toEqual([]);
  await page.screenshot({ path: `${screens}owner-board-1140.png`, fullPage: true });
  await ctx.close();
});

for (const w of WIDTHS) {
  test(`layout_audit ${w.width}`, async ({ browser }) => {
    test.setTimeout(900_000);
    mkdirSync(screens, { recursive: true });
    const issues: string[] = [];
    const all = [...PAGES, ...EXTRA, ...(await cardPages())];
    await visit(browser, w, ADMIN_STATE, all.filter((p) => (p.as ?? 'admin') === 'admin'), issues);
    await visit(browser, w, await userSession(browser), all.filter((p) => p.as === 'user'), issues);
    // вход: без сессии
    const ctx = await browser.newContext({
      storageState: { cookies: [], origins: [] },
      viewport: { width: w.width, height: w.height },
      ...(w.touch ? touch : {}),
    });
      const page = await ctx.newPage();
    await page.goto(base());
    await expect(page.getByRole('button', { name: 'Войти' })).toBeVisible();
    const found = await page.evaluate(auditLayout);
    issues.push(...found.map((f) => `вход · ${w.width}: ${f}`));
    await page.screenshot({ path: `${screens}вход-${w.width}.png`, fullPage: true });
    await ctx.close();
    expect(issues, issues.join('\n')).toEqual([]);
  });
}
