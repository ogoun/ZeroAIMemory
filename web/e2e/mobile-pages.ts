// Общий список адресов обхода узких экранов (M7.2, спецификация §5.1 «Проверка», §5.2 п. 7):
// задача, добавившая страницу или журнал, дописывает её сюда — перед последним элементом или на
// своё место (не в хвост: параллельные задачи иначе правят одну строку).
import { expect, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { loginChangingPassword } from './login';
import { IDEAS_GUID, SOLUTION_GUID } from './seed';
import { ADMIN_STATE } from './session';

/** Контекст адреса: свой пользователь сессии, решение E2E и переменные `E2E_*` global-setup. */
export interface PageCtx {
  /** id пользователя сессии (администратор или пользователь — по `as`). */
  user: string;
  /** GUID решения E2E (`seed.ts`). */
  solution: string;
  /** Значение `E2E_*` из global-setup (нет — ошибка). */
  env: (k: string) => string;
}

export interface MobilePage {
  name: string;
  /** Адрес от корня приложения: `#/…`. */
  path: (c: PageCtx) => string;
  /** Чья сессия: по умолчанию — администратор (`ADMIN_STATE`). */
  as?: 'admin' | 'user';
  /** Вкладки страницы (роль `tab`), которые обход открывает по очереди и проверяет так же. */
  tabs?: string[];
  /** Кнопки (первая с таким именем), которые обход нажимает по очереди — раскрытые строки таблиц. */
  buttons?: string[];
}

/**
 * Журналы решения E2E и Knowledge (`journalsOf`, lib/journals.ts) — для обхода §5.2 п. 7; у решения —
 * кроме названных в списке отдельно («задачи», «insights», «журнал» — Словарь).
 */
const SOLUTION_JOURNALS = ['changelog', 'releases', 'reports', 'code', 'ideas', 'questions', 'vault'];
const KNOWLEDGE_JOURNALS = ['insights', 'glossary', 'tasks', 'ideas', 'questions', 'vault'];

/** Вложение заметки `E2E_NOTE_DOCS` (seed-docs.ts): `sha` — переменная `E2E_*`, имя — файла. */
const attachment = (c: PageCtx, sha: string, file: string) =>
  `#/u/${c.user}/s/knowledge/n/${c.env('E2E_NOTE_DOCS')}/a/${c.env(sha)}/${encodeURIComponent(file)}`;

export const PAGES: MobilePage[] = [
  { name: 'стартовая', path: (c) => `#/u/${c.user}` },
  // «Сессии» (задача 9): список с субагентами под родителем и блок «Без сессии»
  { name: 'сессии', path: () => '#/sessions' },
  { name: 'документ', path: (c) => `#/u/${c.user}/s/knowledge/n/${c.env('E2E_NOTE_MEDIA')}` },
  // журналы «список — карточка» и доска задач (задача 2, §5.2 пп. 1–3)
  { name: 'задачи', path: (c) => `#/u/${c.user}/s/${c.solution}/j/tasks` },
  { name: 'идеи', path: (c) => `#/u/${c.user}/s/${IDEAS_GUID}/j/ideas` },
  { name: 'insights', path: (c) => `#/u/${c.user}/s/${c.solution}/j/insights` },
  // M7.4 (§7.7 п. 5): у журналов Insights, Задачи и Changelog — корзина, карточка записи (запись
  // из адреса) и форма правки (окно «Заменить», правка задачи в карточке, окно правки записи ленты)
  { name: 'insights-корзина', path: (c) => `#/u/${c.user}/s/${c.solution}/j/insights`, buttons: ['Корзина'] },
  { name: 'insights-карточка', path: (c) => `#/u/${c.user}/s/${c.solution}/j/insights/${c.env('E2E_INSIGHT_HYP')}`, buttons: ['Заменить'] },
  { name: 'задачи-корзина', path: (c) => `#/u/${c.user}/s/${c.solution}/j/tasks`, buttons: ['Корзина'] },
  { name: 'задачи-карточка', path: (c) => `#/u/${c.user}/s/${c.solution}/j/tasks/${c.env('E2E_CODE_TASK')}`, buttons: ['Изменить'] },
  { name: 'changelog-корзина', path: (c) => `#/u/${c.user}/s/${c.solution}/j/changelog`, buttons: ['Корзина'] },
  {
    name: 'changelog-запись',
    path: (c) => `#/u/${c.user}/s/${c.solution}/j/changelog/${c.env('E2E_CHANGELOG_DOCS')}`,
    buttons: ['Изменить «Описан формат журналов»'],
  },
  // прочие страницы (задача 3, §5.2 пп. 4, 7): все журналы решения и Knowledge, документ с широкой
  // таблицей и кодом, вложения и просмотрщики, страница отчёта, администрирование, «Аккаунт» и
  // «Мои решения» пользователя, «Подключение агента», «Локальные модели» (M8.10 §17.6г п. 7), «Кэш»
  ...SOLUTION_JOURNALS.map((j) => ({ name: `решение-${j}`, path: (c: PageCtx) => `#/u/${c.user}/s/${c.solution}/j/${j}` })),
  ...KNOWLEDGE_JOURNALS.map((j) => ({ name: `knowledge-${j}`, path: (c: PageCtx) => `#/u/${c.user}/s/knowledge/j/${j}` })),
  {
    name: 'документ-таблица-код',
    path: (c) => `#/u/${c.user}/s/knowledge/n/${c.env('E2E_NOTE_WIDE')}`,
    tabs: ['История', 'Связи'],
  },
  // локальный граф связей (задача 11, §5.10): вид «Граф» вкладки «Связи» — холст во всю ширину
  { name: 'документ-граф', path: (c) => `#/u/${c.user}/s/knowledge/n/${c.env('E2E_NOTE_MEDIA')}`, tabs: ['Связи', 'Граф'] },
  { name: 'вложения', path: (c) => `#/u/${c.user}/s/knowledge/n/${c.env('E2E_NOTE_DOCS')}`, tabs: ['Вложения'] },
  { name: 'вложение-xlsx', path: (c) => attachment(c, 'E2E_XLSX_SHA', 'таблица.xlsx') },
  { name: 'вложение-docx', path: (c) => attachment(c, 'E2E_DOCX_SHA', 'договор.docx') },
  { name: 'вложение-pdf', path: (c) => attachment(c, 'E2E_PDF_SHA', 'отчёт.pdf') },
  { name: 'вложение-pptx', path: (c) => attachment(c, 'E2E_PPTX_SHA', 'доклад.pptx') },
  { name: 'отчёт', path: (c) => `#/u/${c.user}/s/${c.solution}/j/reports/${c.env('E2E_REPORT_PRINT')}` },
  // раскрытые строки: токены пользователя, участники решения (вложенные таблицы и форма в ячейке)
  { name: 'пользователи', path: () => '#/admin', buttons: ['Токены'] },
  { name: 'решения', path: () => '#/admin/solutions', buttons: ['Доступ'] },
  { name: 'настройки', path: () => '#/admin/settings' },
  // M7.6 (§9.9): «Администрирование → Внутренние работы» — форма настроек сервера и пределы
  // пользователей (на телефоне — карточки)
  { name: 'внутренние-работы-сервера', path: () => '#/admin/works' },
  // «Копии» и «Аудит» администратора (задача 7, §5.6 пп. 2, 4): плашка `no_recent_backup`, таблицы
  // копий и событий — карточками на телефоне
  { name: 'копии', path: () => '#/admin/backups' },
  // M8.9 §7: «Обновление» — режим без кнопки с причиной, таблица клиентов `zam` (на телефоне —
  // карточки); доступная версия и ход задачи — подменой ответов в layout.spec.ts
  { name: 'обновление', path: () => '#/admin/update' },
  { name: 'аудит', path: () => '#/admin/audit' },
  // M8.2 §2.4: «Очистка» — форма видов и условия, пояснение о копиях
  { name: 'очистка', path: () => '#/admin/purge' },
  { name: 'индекс', path: () => '#/admin/index' },
  { name: 'подключение-агента', path: () => '#/agent-setup' },
  // подключения карточками, задачи с выбором модели, справка, токены и журнал вызовов (на телефоне —
  // карточки); у администратора — и страница пользователя
  { name: 'локальные-модели', path: () => '#/models' },
  { name: 'локальные-модели-пользователя', path: (c) => `#/models?user=${c.env('E2E_MEMBER_ID')}` },
  { name: 'кэш', path: () => '#/cache' },
  { name: 'аккаунт', path: () => '#/account', as: 'user' },
  { name: 'мои-решения', path: () => '#/my/solutions', as: 'user' },
  // страницы M7.3 (задача 8, §6.9): «Внутренние работы» (очередь и журнал отправок — карточками на
  // телефоне), «Проверка памяти», «Кандидаты в Rules» с открытым кандидатом
  // M7.4 (§7.7 пп. 1–3): блок администратора и страница пользователя глазами администратора; тренд и
  // набор проб с окном «Добавить пробу»; фильтры «Аудита» — на странице «аудит» выше
  { name: 'внутренние-работы', path: () => '#/works' },
  { name: 'внутренние-работы-пользователя', path: (c) => `#/works?user=${c.env('E2E_MEMBER_ID')}` },
  { name: 'проверка-памяти', path: () => '#/check', buttons: ['Добавить пробу'] },
  { name: 'кандидаты-в-rules', path: (c) => `#/proposals/${c.env('E2E_PROPOSAL_FORMS')}` },
  { name: 'журнал', path: (c) => `#/u/${c.user}/s/${c.solution}/j/glossary` },
];

export const env = (k: string): string => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};

/** Контекст адресов для сессии страницы `page` (её cookie): пользователь — из `GET /auth/me`. */
export async function pageCtx(page: Page): Promise<PageCtx> {
  const r = await page.request.get(`${env('E2E_BASE_URL')}api/v1/auth/me`);
  expect(r.ok(), `auth/me: HTTP ${r.status()}`).toBe(true);
  const me = (await r.json()) as { user_id: string };
  return { user: me.user_id, solution: SOLUTION_GUID, env };
}

export type StorageState = Awaited<ReturnType<BrowserContext['storageState']>>;

/**
 * Сессия пользователя (не администратора) для адресов `as: 'user'`: один вход на прогон (лимит
 * входа — 5 в минуту на IP; модуль общий у спек прогона, `workers: 1`), смена пароля при первом
 * входе; cookie — в памяти.
 */
let userState: StorageState | null = null;
export async function userSession(browser: Browser): Promise<StorageState> {
  if (userState) return userState;
  const base = env('E2E_BASE_URL');
  const pass = ['e2e-mobile-pass-1', 'e2e-mobile-pass-2'];
  const ac = await browser.newContext({ storageState: ADMIN_STATE });
  const me = await ac.request.get(`${base}api/v1/auth/me`);
  const { csrf } = (await me.json()) as { csrf: string };
  const name = `e2e-mobile-${Date.now()}`;
  const u = await ac.request.post(`${base}api/v1/admin/users`, { headers: { 'X-CSRF-Token': csrf }, data: { name } });
  expect(u.ok(), `admin/users: HTTP ${u.status()}`).toBe(true);
  const id = ((await u.json()) as { user: { id: string } }).user.id;
  const set = await ac.request.post(`${base}api/v1/admin/users/${id}/password`, {
    headers: { 'X-CSRF-Token': csrf },
    data: { password: pass[0] },
  });
  expect(set.ok(), `пароль: HTTP ${set.status()}`).toBe(true);
  await ac.close();
  const uc = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  // лимит входа общий у спек прогона — вход с повтором при 429 (`login.ts`)
  await loginChangingPassword(uc.request, base, name, pass[0], pass[1]);
  userState = await uc.storageState();
  await uc.close();
  return userState;
}
