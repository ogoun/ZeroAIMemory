// «Локальные модели» (#/models; M8.10, спецификация §17.6г п. 7): подключения моделей списком
// (имя, адрес, модель, «вне локальной сети», задачи), «Добавить», «Изменить» (окно с полем имени),
// «Проверить», «Удалить» (окно с перечнем задач); модель у каждой задачи — выбором сразу (группа
// «Саморефлексия памяти» — пробы, кандидаты в Rules, уборка); у справки к запросу агента — весь блок
// с «Подключения агента» (три положения, пределы, откат выбора при отказе сервера); «Токены моделей»
// и журнал вызовов с именем модели — с «Внутренних работ»; пауза исполнителя — у своего подключения
// с «Подтвердить адрес»; у администратора — страница пользователя (`#/models?user=<id>`).
// Сценарии подключения перенесены из `works.spec.ts` (M7.3–M7.6): запись личного Vault уходит как
// `v:<id>`, её адрес и класс видны до сохранения; проверка — на подставной модели (`mock-model.ts`,
// 127.0.0.1 при `ZAM_WORKS__ALLOW_LOOPBACK=true`); «вне LAN» — TEST-NET-3 (`https://203.0.113.10/v1`,
// без соединения). Каждый сценарий готовит свои подключения сам (`resetWorks` удаляет все).
import { expect, test, type Page, type Request } from '@playwright/test';
import { MOCK_MODELS, type MockRequest } from './mock-model';
import { pageSnapshots } from './page-snaps';
import { MOCK_KEY, addModel, agent, human, modelsOf, resetWorks } from './seed-internal';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const mock = () => env('E2E_MOCK_MODEL');

test.use({ storageState: ADMIN_STATE });
test.describe.configure({ mode: 'serial' });

/** Внешний адрес (TEST-NET-3): классификация без DNS и соединения. */
const EXT_URL = 'https://203.0.113.10/v1';

/** Адрес записи Vault «смена адреса» — правкой агента по токену (как смена `data.url` вне WebUI). */
const setMoveUrl = (url: string) =>
  agent('PATCH', `vault/${env('E2E_VAULT_MOVE')}`, { data: { type: 'token', url, description: 'e2e: подключённая модель' } });

// снимки «до/после» (`E2E_FORMS_SNAP`): без подключений; два подключения (одно вне LAN — у проб) с
// паузой «адрес изменён» у подключения работ (настоящая пауза: адрес записи сменён, проверка — 409)
pageSnapshots('models', () => '#/models', { prepare: (p) => resetWorks(p) });
pageSnapshots('models-two', () => '#/models', {
  prepare: async (p) => {
    await setMoveUrl(`${mock()}/v1`);
    await resetWorks(p);
    await addModel(p, { vault: env('E2E_VAULT_LAN'), name: 'Справка в LAN', tasks: ['preprocess'] });
    await addModel(p, { vault: env('E2E_VAULT_MOVE'), name: 'Модель работ', tasks: ['explain', 'probes', 'rules', 'tidy'] });
    await setMoveUrl(`${mock()}/v2`);
    const id = (await modelsOf(p)).list.find((m) => m.name === 'Модель работ')!.id;
    await human(p, 'POST', 'models/test', { id, task: 'probes' }).catch(() => undefined);
    await setMoveUrl(`${mock()}/v1`);
  },
});
pageSnapshots('models-user', () => `#/models?user=${env('E2E_MEMBER_ID')}`);

/** Ошибки JS и неожиданные HTTP-ответы; `allow` — ожидаемые (409 подтверждения адреса, 422). */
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

async function open(page: Page, hash = '#/models'): Promise<void> {
  await page.goto(`${base()}${hash}`);
  await expect(page.getByRole('heading', { name: /^Локальные модели/, level: 2 })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Подключения', exact: true })).toBeVisible();
}

/** Запросы, принятые подставной моделью. */
const mockRequests = async (): Promise<MockRequest[]> => (await (await fetch(`${mock()}/__requests`)).json()) as MockRequest[];

/** Тела `PATCH /auth/settings` страницы (что именно форма шлёт серверу). */
function patches(page: Page): Record<string, unknown>[] {
  const out: Record<string, unknown>[] = [];
  page.on('request', (r: Request) => {
    if (r.method() === 'PATCH' && new URL(r.url()).pathname.endsWith('/api/v1/auth/settings')) out.push(r.postDataJSON() as Record<string, unknown>);
  });
  return out;
}

/** `models` из тел правок (только правки подключений). */
const modelPatches = (sent: Record<string, unknown>[]) => sent.map((b) => b.models as Record<string, unknown> | undefined).filter((m) => !!m);

const dialog = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
/** Карточка подключения по id. */
const conn = (page: Page, id: string) => page.locator(`li[data-model="${id}"]`);
/** Строка задачи раздела «Задачи». */
const task = (page: Page, key: string) => page.locator(`[data-task="${key}"]`);
/** Итог раздела «Подключения». */
const connStatus = (page: Page, text: string | RegExp) => page.getByRole('region', { name: 'Подключения' }).getByRole('status').filter({ hasText: text });
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);

test('models_add_check_assign_remove', async ({ page }) => {
  const problems = watch(page, (path, st) => st === 422 && path.endsWith('/auth/settings'));
  await resetWorks(page);
  const sent = patches(page);
  await open(page);
  // раздел «Задачи» — строка на задачу перечня сервера, «Саморефлексия памяти» — группой
  await expect(page.getByTestId('models-empty')).toBeVisible();
  const group = page.getByRole('group', { name: 'Саморефлексия памяти' });
  await expect(group.locator('[data-task]')).toHaveCount(3);
  for (const k of ['probes', 'rules', 'tidy']) await expect(group.locator(`[data-task="${k}"]`)).toBeVisible();
  for (const k of ['preprocess', 'explain', 'probes', 'rules', 'tidy']) await expect(page.getByTestId(`models-for-${k}`)).toHaveValue('');
  await expect(page.locator('[data-task="echo"]')).toHaveCount(0);
  // у работ — действующий режим и ссылка на «Внутренние работы»
  await expect(page.getByTestId('models-mode-probes')).toContainText('Исполнитель: выкл');
  await expect(page.getByTestId('models-mode-probes').getByRole('link', { name: 'Режим — на «Внутренних работах»' })).toHaveAttribute('href', '#/works');

  // «Добавить подключение»: имя — первым полем, запись Vault по имени, её адрес и класс — до сохранения
  await page.getByRole('button', { name: 'Добавить подключение', exact: true }).click();
  const d = dialog(page, 'Подключение модели');
  await expect(d).toBeVisible();
  await expect(d.getByLabel('Имя подключения')).toBeFocused();
  await d.getByLabel('Запись Vault').selectOption({ label: `E2E модель (LAN) — ${mock()}/v1` });
  await expect(d.getByTestId('models-address')).toContainText(`${mock()}/v1`);
  await expect(d.getByTestId('models-address')).toContainText('эта же машина');
  await d.getByLabel('Имя модели').fill('e2e-mock');
  // рецепт body_extra — в поле JSON
  await d.getByRole('button', { name: 'Ответ — JSON-объект' }).click();
  await expect(d.getByRole('textbox', { name: /^body_extra/ })).toHaveValue(/"response_format"/);
  // «Проверить подключение» до сохранения — входом окна (`conn`), с ключом записи
  let before = (await mockRequests()).length;
  await d.getByRole('button', { name: 'Проверить подключение', exact: true }).click();
  await expect(d.getByRole('status')).toContainText('Подключение работает');
  expect((await mockRequests()).slice(before).map((r) => [r.kind, r.path, r.model, r.auth])).toEqual([['test', '/v1/chat/completions', 'e2e-mock', true]]);
  expect(modelPatches(sent)).toEqual([]);
  await d.getByLabel('Имя подключения').fill('E2E LAN');
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(connStatus(page, 'Подключение «E2E LAN» добавлено.')).toBeVisible();
  // форма шлёт `add` с записью Vault по id (`v:<id>`), без назначения (окно — не из строки задачи)
  const add = modelPatches(sent).at(-1)!;
  expect(Object.keys(add)).toEqual(['add']);
  expect(add.add).toMatchObject({
    name: 'E2E LAN',
    vault: `v:${env('E2E_VAULT_LAN')}`,
    protocol: 'openai',
    model: 'e2e-mock',
    auth: 'key',
    body_extra: { response_format: { type: 'json_object' } },
  });
  const id = (await modelsOf(page)).list.find((m) => m.name === 'E2E LAN')!.id;
  const card = conn(page, id);
  await expect(card.getByTestId('model-summary')).toHaveText(`OpenAI-совместимый (Chat Completions) · ${mock()}/v1 · модель e2e-mock`);
  await expect(card.getByTestId('model-tasks')).toHaveText('Задачи: не назначено задачам');
  await expect(card.getByTestId('model-external')).toHaveCount(0);

  // «Проверить» у подключения — сохранённое по id
  before = (await mockRequests()).length;
  await page.getByRole('button', { name: 'Проверить: E2E LAN', exact: true }).click();
  await expect(connStatus(page, /^«E2E LAN»: Подключение работает: ответ за \d+ мс\./)).toBeVisible();
  expect((await mockRequests()).slice(before).map((r) => [r.kind, r.model])).toEqual([['test', 'e2e-mock']]);

  // модель задачи — выбором сразу (правило Д): `for` одной задачи
  await page.getByTestId('models-for-probes').selectOption({ label: 'E2E LAN' });
  await expect(task(page, 'probes').getByRole('status')).toHaveText('Модель задачи — «E2E LAN».');
  expect(modelPatches(sent).at(-1)).toEqual({ for: { probes: id } });
  await expect(card.getByTestId('model-tasks')).toHaveText('Задачи: Пробные вопросы ночной проверки');
  expect((await modelsOf(page)).for.probes).toBe(id);
  // «Проверить» у строки задачи — её модель
  await task(page, 'probes').getByRole('button', { name: 'Проверить: Пробные вопросы ночной проверки', exact: true }).click();
  await expect(task(page, 'probes').getByRole('status')).toContainText('Подключение работает');

  // «Внутренние работы»: режим «модель» — у вида с моделью; общий — 422 с задачами без модели,
  // выбор откатывается (DOM — явно)
  await page.goto(`${base()}#/works`);
  await expect(page.getByRole('heading', { name: 'Внутренние работы', exact: true })).toBeVisible();
  await expect(page.getByTestId('works-tokens-link').getByRole('link', { name: 'Локальные модели' })).toHaveAttribute('href', '#/models');
  const modelRadio = page.getByRole('radio', { name: /^модель/ });
  await expect(modelRadio).toBeEnabled();
  // щелчок, а не `check()`: страница при отказе сервера сразу возвращает прежний выбор, и `check()`
  // падал бы «did not change its state», если ответ успел раньше его сверки
  await modelRadio.click();
  await expect(page.getByTestId('works-mode-error')).toHaveText(
    // порядок — видов сервера (`WorkKind::ALL`)
    'Режим «модель» — только у работ с моделью задачи: модель не выбрана — Кандидаты в Rules, Уборка памяти, Объяснения в «Предложениях», Предложения в общую память команды. ' +
      'Выберите её на вкладке «Локальные модели» или оставьте этим работам другой режим.',
  );
  await expect(modelRadio).not.toBeChecked();
  await expect(page.getByRole('radio', { name: /^выкл/ })).toBeChecked();
  const probes = page.locator('select[data-kind="probes"]');
  // `disabled` пункта — свойством: `toBeDisabled` у `<option>` внутри `<label>` Playwright
  // проверяет у `select` метки (ретаргет «follow-label»), а он доступен
  await expect(probes.locator('option[value="model"]')).toHaveJSProperty('disabled', false);
  await expect(page.locator('select[data-kind="rules"]').locator('option[value="model"]')).toHaveJSProperty('disabled', true);
  await probes.selectOption('model');
  await expect(page.getByTestId('works-effective-probes')).toHaveText('действует: модель');

  // «Удалить» — окно с перечнем задач; режим «модель» вида без модели — строка со ссылкой
  await page.goto(`${base()}#/models`);
  await expect(page.getByTestId('models-mode-probes')).toContainText('Исполнитель: модель');
  await page.getByRole('button', { name: 'Удалить: E2E LAN', exact: true }).click();
  const rm = dialog(page, 'Удалить подключение «E2E LAN»?');
  await expect(rm).toBeVisible();
  await expect(rm).toContainText(
    'Подключение «E2E LAN» удалится, у задач не останется модели: Пробные вопросы ночной проверки. Режим «модель» у этих работ перестанет действовать, пока не выберете другую модель.',
  );
  // опасное подтверждение: фокус — на «Отмена»
  await expect(rm.getByRole('button', { name: 'Отмена', exact: true })).toBeFocused();
  await rm.getByRole('button', { name: 'Удалить', exact: true }).click();
  await expect(rm).toBeHidden();
  await expect(connStatus(page, 'Подключение «E2E LAN» удалено.')).toBeVisible();
  expect(modelPatches(sent).at(-1)).toEqual({ remove: id });
  await expect(conn(page, id)).toHaveCount(0);
  await expect(page.getByTestId('models-for-probes')).toHaveValue('');
  await page.goto(`${base()}#/works`);
  const noModel = page.getByTestId('works-no-model-probes');
  await expect(noModel).toHaveText('Модель для задачи не выбрана — на вкладке Локальные модели');
  await expect(noModel.getByRole('link', { name: 'Локальные модели' })).toHaveAttribute('href', '#/models');
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_two_connections_rename_unique', async ({ page }) => {
  const problems = watch(page);
  await resetWorks(page);
  const help = await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E справка', tasks: ['preprocess', 'tidy'] });
  const works = await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E пробы', model: 'e2e-other', tasks: ['probes', 'rules'] });
  const sent = patches(page);
  await open(page);
  await expect(page.getByRole('list', { name: 'Подключения' }).locator('li[data-model]')).toHaveCount(2);
  await expect(page.getByTestId('models-for-preprocess')).toHaveValue(help);
  await expect(page.getByTestId('models-for-tidy')).toHaveValue(help);
  await expect(page.getByTestId('models-for-probes')).toHaveValue(works);
  await expect(page.getByTestId('models-for-rules')).toHaveValue(works);
  await expect(page.getByTestId('models-for-explain')).toHaveValue('');
  await expect(conn(page, help).getByTestId('model-tasks')).toHaveText('Задачи: Справка к запросу агента, Уборка памяти');
  // строка без модели — «Добавить подключение» с именем задачи
  await expect(task(page, 'explain').getByRole('button', { name: 'Добавить подключение: Объяснения в «Предложениях»', exact: true })).toBeVisible();
  // переназначение и «не выбрана» — по одной правке `for`
  await page.getByTestId('models-for-tidy').selectOption({ label: 'E2E пробы' });
  await expect(task(page, 'tidy').getByRole('status')).toHaveText('Модель задачи — «E2E пробы».');
  await page.getByTestId('models-for-rules').selectOption({ label: 'не выбрана' });
  await expect(task(page, 'rules').getByRole('status')).toHaveText('Модель задачи не выбрана.');
  expect(modelPatches(sent)).toEqual([{ for: { tidy: works } }, { for: { rules: null } }]);
  await expect(conn(page, works).getByTestId('model-tasks')).toHaveText('Задачи: Пробные вопросы ночной проверки, Уборка памяти');
  expect((await modelsOf(page)).for).toMatchObject({ preprocess: help, probes: works, rules: null, tidy: works, explain: null });

  // новое подключение из строки задачи — сразу ей (`for: {explain: "new"}`); имя пусто — по модели
  await task(page, 'explain').getByRole('button', { name: 'Добавить подключение: Объяснения в «Предложениях»', exact: true }).click();
  const d = dialog(page, 'Подключение модели');
  await d.getByLabel('Запись Vault').selectOption({ label: `E2E модель (LAN) — ${mock()}/v1` });
  await d.getByLabel('Имя модели').fill('e2e-mock');
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(connStatus(page, 'Подключение «e2e-mock» добавлено и выбрано для задачи «Объяснения в «Предложениях»».')).toBeVisible();
  const add = modelPatches(sent).at(-1)!;
  expect(add.for).toEqual({ explain: 'new' });
  expect((add.add as { name: string }).name).toBe('e2e-mock');
  const third = (await modelsOf(page)).list.find((m) => m.name === 'e2e-mock')!.id;
  await expect(page.getByTestId('models-for-explain')).toHaveValue(third);

  // переименование — только `{update: {id, name}}`
  await page.getByRole('button', { name: 'Изменить: E2E пробы', exact: true }).click();
  await expect(d.getByLabel('Имя подключения')).toHaveValue('E2E пробы');
  await expect(d.getByLabel('Имя подключения')).toBeFocused();
  await d.getByLabel('Имя подключения').fill('E2E пробы 2');
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(connStatus(page, 'Подключение «E2E пробы 2» сохранено.')).toBeVisible();
  expect(modelPatches(sent).at(-1)).toEqual({ update: { id: works, name: 'E2E пробы 2' } });
  await expect(page.getByTestId('models-for-probes').locator('option:checked')).toHaveText('E2E пробы 2');

  // имя уникально без учёта регистра — проверка до отправки, поле помечено
  const n = modelPatches(sent).length;
  await page.getByRole('button', { name: 'Изменить: E2E справка', exact: true }).click();
  await d.getByLabel('Имя подключения').fill('e2e ПРОБЫ 2');
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d.getByRole('alert')).toContainText('Подключение «e2e ПРОБЫ 2» уже есть — имя должно быть уникальным.');
  await expect(d.getByLabel('Имя подключения')).toHaveAttribute('aria-invalid', 'true');
  expect(modelPatches(sent).length).toBe(n);
  // несохранённое — окно спрашивает внутри себя; закрыть без сохранения
  await d.getByRole('button', { name: 'Отмена', exact: true }).click();
  await d.getByRole('button', { name: 'Закрыть без сохранения', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(conn(page, help).locator('.conn-name')).toHaveText('E2E справка');

  // «Удалить» подключения справки: в окне — и справка
  await page.getByRole('button', { name: 'Удалить: E2E справка', exact: true }).click();
  const rm = dialog(page, 'Удалить подключение «E2E справка»?');
  await expect(rm).toContainText('у задач не останется модели: Справка к запросу агента.');
  await expect(rm).toContainText('Справка к запросу агента перестанет действовать — агент получит обычные подсказки.');
  await expect(rm).not.toContainText('Режим «модель»');
  await rm.getByRole('button', { name: 'Удалить', exact: true }).click();
  await expect(rm).toBeHidden();
  await expect(page.getByTestId('models-for-preprocess')).toHaveValue('');

  // телефон: карточки и строки задач без горизонтальной прокрутки
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(conn(page, works)).toBeVisible();
  expect(await noHScroll(page)).toBe(true);
  await page.setViewportSize({ width: 1280, height: 900 });
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_journal_model_name_no_duration_dash', async ({ page }) => {
  // финальное ревью M7.3, Minor 2: строки журнала без длительности (`aborted`, `internal`) — «—» с
  // подсказкой, а не «0 мс»; M8.10 §17.6г п. 6: столбец «Модель» — имя подключения и модель (у
  // строки без подключения — только модель); строки подставлены
  const problems = watch(page);
  const row = (outcome: string, ms: number | null, name: string | null) => ({
    ts: new Date().toISOString(),
    work: null,
    kind: 'probes',
    host: '127.0.0.1:9',
    model: 'e2e-mock',
    model_id: name ? '01KQ00000000000000000E2EMJ' : null,
    model_name: name,
    input_tokens: 10,
    output_tokens: 0,
    estimated: true,
    ms,
    outcome,
    http_status: null,
    external: false,
    items: 1,
    run: 'manual:e2e',
  });
  await page.route(/\/api\/v1\/works\/calls(\?.*)?$/, (r) =>
    r.fulfill({ json: { days: 7, calls: [row('aborted', null, 'Qwen в LAN'), row('internal', null, null), row('ok', 85, 'Qwen в LAN')] } }),
  );
  await open(page);
  const disclosure = page.getByTestId('models-calls');
  await expect(disclosure).not.toHaveAttribute('open', '');
  await expect(disclosure.getByRole('heading', { name: 'Журнал вызовов (3)' })).toBeVisible();
  const journal = page.getByRole('table', { name: 'Журнал вызовов' });
  await expect(journal).toBeHidden();
  await disclosure.locator('summary').click();
  await expect(disclosure).toHaveAttribute('open', '');
  await expect(journal).toBeVisible();
  const ms = journal.getByTestId('call-ms');
  await expect(ms).toHaveCount(3);
  await expect(ms.nth(0)).toHaveText('—');
  await expect(ms.nth(0)).toHaveAttribute('title', /ответа не было/);
  await expect(ms.nth(1)).toHaveText('—');
  await expect(ms.nth(2)).toHaveText('85');
  await expect(ms.nth(2)).not.toHaveAttribute('title', /.+/);
  const model = journal.getByTestId('call-model');
  await expect(model.nth(0).locator('b')).toHaveText('Qwen в LAN');
  await expect(model.nth(0)).toContainText('e2e-mock');
  await expect(model.nth(1)).toHaveText('e2e-mock');
  await expect(model.nth(1).locator('b')).toHaveCount(0);
  // телефон — карточки: имя подключения и модель в строке
  await page.setViewportSize({ width: 390, height: 844 });
  const cards = page.getByRole('list', { name: 'Журнал вызовов' });
  await expect(cards.getByTestId('call-model').first()).toContainText('«Qwen в LAN» (e2e-mock) · 127.0.0.1:9');
  expect(await noHScroll(page)).toBe(true);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.unroute(/\/api\/v1\/works\/calls(\?.*)?$/);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_external_testnet', async ({ page }) => {
  const problems = watch(page);
  await resetWorks(page);
  const lan = await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E LAN', tasks: ['tidy'] });
  await open(page);
  await expect(page.getByTestId('models-external')).toHaveCount(0);
  await page.getByRole('button', { name: 'Добавить подключение', exact: true }).click();
  const d = dialog(page, 'Подключение модели');
  await d.getByLabel('Имя подключения').fill('E2E внешняя');
  await d.getByLabel('Запись Vault').selectOption({ label: `E2E модель (вне LAN) — ${EXT_URL}` });
  // до сохранения: адрес и предупреждение «вне LAN» (литерал TEST-NET-3: без DNS и соединения)
  await expect(d.getByTestId('models-address')).toContainText(EXT_URL);
  await expect(d.getByTestId('models-address')).toContainText('Данные памяти уйдут за пределы локальной сети: 203.0.113.10');
  await d.getByLabel('Имя модели').fill('e2e-mock');
  const before = (await mockRequests()).length;
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  // предупреждение ответа `models_external` — в итоге сохранения; метка у карточки
  await expect(
    connStatus(page, 'Подключение «E2E внешняя» добавлено. Адрес вне локальной сети (203.0.113.10): данные памяти будут уходить этому поставщику.'),
  ).toBeVisible();
  const ext = (await modelsOf(page)).list.find((m) => m.name === 'E2E внешняя')!;
  // класс — поле сервера в ответе настроек (по закреплённому адресу, без DNS при чтении)
  expect([ext.host, ext.external]).toEqual(['203.0.113.10', true]);
  await expect(conn(page, ext.id).getByTestId('model-external')).toHaveText('вне локальной сети');
  // не назначено задачам — данные не уходят: общей плашки нет
  await expect(page.getByTestId('models-external')).toHaveCount(0);
  await page.getByTestId('models-for-probes').selectOption({ label: 'E2E внешняя' });
  await expect(task(page, 'probes').getByRole('status')).toContainText('Модель задачи — «E2E внешняя».');
  const banner = page.getByTestId('models-external');
  // задача назначена, но не действует (вид — «выкл»): «уйдут» (рецензия T13д, Minor 3)
  await expect(banner).toContainText('Данные памяти уйдут за пределы локальной сети, когда задачи заработают');
  await expect(banner).toContainText('«E2E внешняя» — 203.0.113.10: Пробные вопросы ночной проверки — сейчас не уходят');
  // вид — в режиме «модель»: «уходят»
  await human(page, 'PATCH', 'auth/settings', { works: { kinds: { probes: 'model' } } });
  await page.reload();
  await expect(banner).toContainText('Данные памяти уходят за пределы локальной сети');
  await expect(banner).toContainText('«E2E внешняя» — 203.0.113.10: Пробные вопросы ночной проверки');
  await expect(banner).not.toContainText('сейчас не уходят');
  await page.reload();
  await expect(page.getByTestId('models-external')).toContainText('«E2E внешняя» — 203.0.113.10');
  // справке — тоже: предупреждение в её блоке
  await page.getByTestId('models-for-preprocess').selectOption({ label: 'E2E внешняя' });
  await expect(page.getByTestId('pre-external')).toContainText('Модель справки вне локальной сети: 203.0.113.10.');
  // проверка к нему не нажималась: обращений к модели нет
  expect((await mockRequests()).length).toBe(before);
  // «Удалить» — плашки нет
  await page.getByRole('button', { name: 'Удалить: E2E внешняя', exact: true }).click();
  await dialog(page, 'Удалить подключение «E2E внешняя»?').getByRole('button', { name: 'Удалить', exact: true }).click();
  await expect(page.getByTestId('models-external')).toHaveCount(0);
  await expect(page.getByTestId('pre-external')).toHaveCount(0);
  // плашка — только по полю сервера: подключение в LAN, закреплённое во внешнее имя (ответ
  // подставлен — DNS в e2e нет; правило сервера — тесты Rust)
  await page.route(/\/api\/v1\/auth\/settings$/, async (r) => {
    if (r.request().method() !== 'GET') return r.continue();
    const resp = await r.fetch();
    const j = (await resp.json()) as { models: { list: Record<string, unknown>[] } };
    j.models.list = j.models.list.map((m) => (m.id === lan ? { ...m, host: 'models.example.com', external: true } : m));
    return r.fulfill({ response: resp, json: j });
  });
  await page.reload();
  await expect(page.getByTestId('models-external')).toContainText('«E2E LAN» — models.example.com: Уборка памяти');
  await page.unroute(/\/api\/v1\/auth\/settings$/);
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_pause_dot_and_confirm_address', async ({ page }) => {
  const problems = watch(page, (path, st) => st === 409 && (path.endsWith('/auth/settings') || path.endsWith('/models/test')));
  const vault = env('E2E_VAULT_MOVE');
  const setUrl = (path: string) => setMoveUrl(`${mock()}${path}`);
  await setUrl('/v1');
  await resetWorks(page);
  // подключение исполнителя: назначено виду работ, вид — в режиме «модель»
  const id = await addModel(page, { vault, name: 'E2E смена адреса', tasks: ['probes'], works: { kinds: { probes: 'model' } } });
  const other = await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E справка', tasks: ['preprocess'] });
  const sent = patches(page);
  try {
    // агент по токену правит `data.url` записи подключения — сервер это видит перед обращением
    await setUrl('/v2');
    await open(page);
    await expect(page.getByTestId('works-dot')).toHaveCount(0);
    const before = (await mockRequests()).length;
    await page.getByRole('button', { name: 'Проверить: E2E смена адреса', exact: true }).click();
    await expect(page.getByRole('alert').filter({ hasText: 'Адрес подключения изменён' })).toBeVisible();
    // на новый адрес запрос не ушёл
    expect((await mockRequests()).slice(before)).toEqual([]);
    // пауза — у своего подключения: «был → стал» полными адресами, точка у «Внутренних работ»
    const pause = conn(page, id).getByTestId('models-pause');
    await expect(pause.getByTestId('models-pause-change')).toHaveText(`Был ${mock()}/v1 → стал ${mock()}/v2`);
    await expect(conn(page, other).getByTestId('models-pause')).toHaveCount(0);
    await expect(page.getByTestId('works-dot')).toBeVisible();
    await page.reload();
    await expect(page.getByTestId('works-dot')).toBeVisible();
    await expect(conn(page, id).getByTestId('models-pause')).toBeVisible();
    // «Внутренние работы» — плашка паузы с именем подключения и ссылкой сюда
    await page.goto(`${base()}#/works`);
    const wp = page.getByTestId('works-pause');
    await expect(wp).toContainText('Подключение «E2E смена адреса».');
    await expect(wp.getByRole('link', { name: 'Локальные модели' })).toHaveAttribute('href', '#/models');
    await expect(page.getByTestId('works-effective-probes')).toContainText('действует: выкл');
    await open(page);

    // переименование паузу не снимает (только имя — без проверки адреса)
    await page.getByRole('button', { name: 'Изменить: E2E смена адреса', exact: true }).click();
    const cd = dialog(page, 'Подключение модели');
    await cd.getByLabel('Имя подключения').fill('E2E смена адреса 2');
    await cd.getByRole('button', { name: 'Сохранить', exact: true }).click();
    await expect(cd).toBeHidden();
    await expect(connStatus(page, 'Подключение «E2E смена адреса 2» сохранено.')).toBeVisible();
    await expect(conn(page, id).getByTestId('models-pause')).toBeVisible();

    // адрес меняют ещё раз, пока человек смотрит: «Подтвердить адрес» видел …/v2 — 409 с новыми
    await setUrl('/v3');
    await conn(page, id).getByRole('button', { name: 'Подтвердить адрес', exact: true }).click();
    const d = dialog(page, 'Подтвердить новый адрес подключения?');
    // фокус — на «Отмена» (финальное ревью M7.3, Minor 10); основная кнопка — не красная
    await expect(d.getByRole('button', { name: 'Отмена', exact: true })).toBeFocused();
    await expect(d.getByRole('button', { name: 'Подтвердить адрес', exact: true })).not.toHaveClass(/danger/);
    // адреса — моноширинно, каждый своей строкой
    await expect(d.getByTestId('models-confirm-was')).toHaveText(`${mock()}/v1`);
    await expect(d.getByTestId('models-confirm-now')).toHaveText(`${mock()}/v2`);
    expect(await d.getByTestId('models-confirm-now').evaluate((e) => getComputedStyle(e).fontFamily)).toMatch(/mono|Consolas/i);
    await d.getByRole('button', { name: 'Подтвердить адрес', exact: true }).click();
    await expect(d.getByRole('alert')).toContainText(`Адрес снова изменился: был ${mock()}/v1 → стал ${mock()}/v3`);
    await expect(d.getByTestId('models-confirm-now')).toHaveText(`${mock()}/v3`);
    await d.getByRole('button', { name: 'Подтвердить адрес', exact: true }).click();
    await expect(d).toBeHidden();
    await expect(connStatus(page, `Адрес подтверждён: ${mock()}/v3. Пауза снята.`)).toBeVisible();
    await expect(page.getByTestId('models-pause')).toHaveCount(0);
    await expect(page.getByTestId('works-dot')).toHaveCount(0);
    // «Подтвердить адрес» — `update` с записью `v:<id>` и `confirm_url` = «стал»
    const confirms = modelPatches(sent)
      .map((m) => m.update as { id: string; vault?: string; confirm_url?: string } | undefined)
      .filter((u) => u?.confirm_url);
    expect(confirms.map((u) => [u!.id, u!.vault, u!.confirm_url])).toEqual([
      [id, `v:${vault}`, `${mock()}/v2`],
      [id, `v:${vault}`, `${mock()}/v3`],
    ]);
    // подключение снова работает — на подтверждённый адрес
    await page.getByRole('button', { name: 'Проверить: E2E смена адреса 2', exact: true }).click();
    await expect(connStatus(page, /^«E2E смена адреса 2»: Подключение работает/)).toBeVisible();
    expect((await mockRequests()).at(-1)?.path).toBe('/v3/chat/completions');
  } finally {
    await setUrl('/v1');
    await resetWorks(page);
  }
  expect(problems, problems.join('\n')).toEqual([]);
});

/** Запись личного Vault по REST (сессия человека): адрес `url`, значение — ключ подставной модели. */
const vaultItem = (page: Page, title: string, url: string) =>
  human<{ id: string }>(page, 'POST', 'spaces/knowledge/vault', { title, data: { type: 'token', url }, secret: MOCK_KEY });

test('models_vault_choices_new_record_fix_url', async ({ page }) => {
  const problems = watch(page);
  await resetWorks(page);
  const sent = patches(page);
  await open(page);
  await page.getByRole('button', { name: 'Добавить подключение', exact: true }).click();
  const d = dialog(page, 'Подключение модели');
  await expect(d).toBeVisible();
  // решение 166: в выборе — записи с адресом API, пункт «<имя> — <адрес>»; хоста с описанием нет
  const labels = await d.getByLabel('Запись Vault').locator('option').allTextContents();
  expect(labels).toContain(`E2E модель (LAN) — ${mock()}/v1`);
  expect(labels.some((l) => l.includes('E2E хост') || l.includes('SSH'))).toBe(false);
  expect(labels.every((l) => / — https?:\/\//.test(l))).toBe(true);
  await expect(d).toContainText('Запись вашего Vault, где хранятся адрес API модели и ключ доступа. Выберите сервер модели или создайте запись');

  // решение 167: «Новая запись…» — окно записи поверх окна подключения; после «Создать» запись выбрана
  const title = `E2E модель без пути ${Date.now().toString(36)}`;
  await d.getByRole('button', { name: 'Новая запись…', exact: true }).click();
  const v = dialog(page, 'Новая запись Vault');
  await expect(v).toBeVisible();
  await expect(v.getByLabel('Название')).toBeFocused();
  await v.getByLabel('Название').fill(title);
  await v.getByLabel('Адрес API').fill(mock());
  await v.getByLabel('Ключ доступа').fill(MOCK_KEY);
  await v.getByRole('button', { name: 'Создать', exact: true }).click();
  await expect(v).toBeHidden();
  await expect(d).toBeVisible();
  await expect(d.getByLabel('Запись Vault').locator('option:checked')).toHaveText(`${title} — ${mock()}`);
  await expect(d.getByRole('status')).toContainText(`Запись «${title}» сохранена и выбрана.`);
  await expect(d.getByLabel(/^Ключ/)).toHaveValue('key');
  // решение 168: адрес без /v1 — предупреждение с полным адресом запроса
  await expect(d.getByTestId('models-path-warning')).toContainText(
    `Адрес без /v1 — запрос уйдёт на ${mock()}/chat/completions; обычно нужен ${mock()}/v1`,
  );
  await d.getByLabel('Имя модели').fill('e2e-mock');
  // имя пусто — по имени модели
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(connStatus(page, 'Подключение «e2e-mock» добавлено.')).toBeVisible();
  // решение 169: проверка — «по адресу нет API» и полный адрес запроса
  await page.getByRole('button', { name: 'Проверить: e2e-mock', exact: true }).click();
  const err = page.getByRole('alert').filter({ hasText: 'Подключение не работает' });
  await expect(err).toContainText('по адресу нет API');
  await expect(err).toContainText(`Адрес запроса: ${mock()}/chat/completions`);

  // «Исправить адрес»: окно записи с адресом + /v1, ключ не трогается — проверка проходит
  await page.getByRole('button', { name: 'Изменить: e2e-mock', exact: true }).click();
  await d.getByTestId('models-path-warning').getByRole('button', { name: 'Исправить адрес', exact: true }).click();
  const e = dialog(page, 'Изменить запись Vault');
  await expect(e).toBeVisible();
  await expect(e.getByLabel('Адрес API')).toHaveValue(`${mock()}/v1`);
  await expect(e.getByLabel('Ключ доступа')).toHaveValue('');
  await e.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(e).toBeHidden();
  await expect(d.getByTestId('models-path-warning')).toHaveCount(0);
  await expect(d.getByTestId('models-request-url')).toContainText(`${mock()}/v1/chat/completions`);
  await expect(d.getByRole('status')).toContainText('Новый адрес подключения подтвердится при сохранении.');
  // проверка набранного (адрес записи изменён в окне) — входом окна, без сохранения
  const before = (await mockRequests()).length;
  await d.getByRole('button', { name: 'Проверить подключение', exact: true }).click();
  await expect(d.getByRole('status')).toContainText('Подключение работает');
  expect((await mockRequests()).slice(before).map((r) => [r.path, r.auth])).toEqual([['/v1/chat/completions', true]]);
  // окно записи поверх окна подключения: Esc закрывает только его, фокус — на «Новая запись…»
  const add = d.getByRole('button', { name: 'Новая запись…', exact: true });
  await add.click();
  await expect(v).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(v).toBeHidden();
  await expect(d).toBeVisible();
  await expect(add).toBeFocused();
  // сохранение — с подтверждением своего нового адреса (`confirm_url`)
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(connStatus(page, 'Подключение «e2e-mock» сохранено.')).toBeVisible();
  const upd = modelPatches(sent).at(-1)!.update as Record<string, unknown>;
  expect(upd.confirm_url).toBe(`${mock()}/v1`);
  await expect(page.getByTestId('model-summary')).toContainText(`${mock()}/v1`);
  // телефон: «Назад» закрывает только верхнее окно, страница без горизонтальной прокрутки
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'Изменить: e2e-mock', exact: true }).click();
  await expect(d).toBeVisible();
  await add.click();
  await expect(v).toBeVisible();
  expect(await noHScroll(page)).toBe(true);
  await page.goBack({ waitUntil: 'commit' });
  await expect(v).toBeHidden();
  await expect(d).toBeVisible();
  await page.goBack({ waitUntil: 'commit' });
  await expect(d).toBeHidden();
  await expect(page).toHaveURL(/#\/models$/);
  await page.setViewportSize({ width: 1280, height: 900 });
  // значение ключа ни в теле PATCH подключения, ни на странице
  expect(JSON.stringify(sent)).not.toContain(MOCK_KEY);
  expect(await page.content()).not.toContain(MOCK_KEY);
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_test_errors_401_404', async ({ page }) => {
  const problems = watch(page);
  await resetWorks(page);
  const id = await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E ошибки', model: 'e2e-401' });
  await open(page);
  await page.getByRole('button', { name: 'Проверить: E2E ошибки', exact: true }).click();
  const err = page.getByRole('alert').filter({ hasText: 'Подключение не работает' });
  await expect(err).toContainText('«E2E ошибки»: Подключение не работает');
  await expect(err).toContainText('ключ не подошёл');
  await expect(err).toContainText(`Адрес запроса: ${mock()}/v1/chat/completions`);
  // модели нет: список моделей сервера
  await human(page, 'PATCH', 'auth/settings', { models: { update: { id, model: 'e2e-missing' } } });
  await page.reload();
  await page.getByRole('button', { name: 'Проверить: E2E ошибки', exact: true }).click();
  await expect(err).toContainText(`по адресу отвечает API, но модели «e2e-missing» на нём нет — есть: ${MOCK_MODELS.join(', ')}`);
  // подключение не назначено видам работ — отказ паузу не ставит
  await expect(page.getByTestId('models-pause')).toHaveCount(0);
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_protocol_anthropic', async ({ page }) => {
  const problems = watch(page);
  await resetWorks(page);
  const title = `E2E Anthropic ${Date.now().toString(36)}`;
  const item = await vaultItem(page, title, mock());
  const sent = patches(page);
  await open(page);
  await page.getByRole('button', { name: 'Добавить подключение', exact: true }).click();
  const d = dialog(page, 'Подключение модели');
  await d.getByLabel('Имя подключения').fill('E2E Claude');
  await d.getByLabel('Протокол').selectOption({ label: 'Anthropic Messages' });
  await d.getByLabel('Запись Vault').selectOption({ label: `${title} — ${mock()}` });
  // у Anthropic: поля предела нет, адрес без /v1 — норма, запрос — <адрес>/v1/messages
  await expect(d.getByLabel('Поле предела')).toHaveCount(0);
  await expect(d.getByTestId('models-path-warning')).toHaveCount(0);
  await expect(d.getByTestId('models-request-url')).toContainText(`${mock()}/v1/messages`);
  await d.getByLabel('Имя модели').fill('claude-e2e');
  await d.getByRole('button', { name: 'Меньше размышлений (effort: low)', exact: true }).click();
  await expect(d.getByRole('textbox', { name: /^body_extra/ })).toHaveValue(/"output_config"/);
  // параметры выборки Anthropic не принимает — ошибка до сохранения
  await d.getByRole('textbox', { name: /^body_extra/ }).fill('{"temperature": 0.2}');
  await expect(d.getByRole('alert')).toContainText('temperature');
  await d.getByRole('textbox', { name: /^body_extra/ }).fill('{"output_config": {"effort": "low"}}');
  await d.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(d).toBeHidden();
  const add = modelPatches(sent).at(-1)!.add as Record<string, unknown>;
  expect(add).toMatchObject({ name: 'E2E Claude', protocol: 'anthropic', vault: `v:${item.id}`, token_field: 'auto', body_extra: { output_config: { effort: 'low' } } });
  await expect(page.getByTestId('model-summary')).toContainText('Anthropic Messages · ');
  await expect(page.getByTestId('model-summary')).toContainText(' · модель claude-e2e');
  // проверка подключения — протоколом подключения на заглушке
  const before = (await mockRequests()).length;
  await page.getByRole('button', { name: 'Проверить: E2E Claude', exact: true }).click();
  await expect(connStatus(page, /^«E2E Claude»: Подключение работает: ответ за \d+ мс\./)).toBeVisible();
  const reqs = (await mockRequests()).slice(before);
  expect(reqs.map((r) => [r.protocol, r.kind, r.path, r.model, r.auth])).toEqual([['anthropic', 'test', '/v1/messages', 'claude-e2e', true]]);
  // телефон: окно без горизонтальной прокрутки, «Поле предела» скрыто
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'Изменить: E2E Claude', exact: true }).click();
  await expect(d).toBeVisible();
  await expect(d.getByLabel('Протокол')).toHaveValue('anthropic');
  await expect(d.getByLabel('Поле предела')).toHaveCount(0);
  expect(await noHScroll(page)).toBe(true);
  await d.getByRole('button', { name: 'Закрыть', exact: true }).first().click();
  await page.setViewportSize({ width: 1280, height: 900 });
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

// M8.10 §17.5 и §17.6г п. 7: справка к запросу агента — в строке задачи «Справка к запросу агента»:
// три положения и подпись действующего значения (признак `preprocess_server_default`), «Включена»
// — после выбора модели справки, отказ сервера — выбор снова по сохранённому; без признака — флажок.
test('models_preprocess_choices_and_rollback', async ({ page }) => {
  const problems = watch(page, (path, st) => st === 422 && path.endsWith('/auth/settings'));
  await resetWorks(page);
  await open(page);
  const sec = page.getByTestId('models-preprocess');
  await expect(sec).toBeVisible();
  const radio = (name: string) => sec.getByRole('radio', { name, exact: true });
  for (const n of ['Как на сервере', 'Включена', 'Выключена']) await expect(radio(n)).toBeVisible();
  const now = sec.getByTestId('pre-now');
  await radio('Выключена').check();
  await expect(sec.getByTestId('pre-notice')).toHaveText('Препроцессинг запроса выключен.');
  await expect(now).toHaveText('Сейчас: выключена');
  await expect(radio('Выключена')).toBeChecked();
  await expect(sec.getByTestId('pre-effective')).toContainText('Выключен');
  // «как на сервере»: умолчание сервера — включена
  await radio('Как на сервере').check();
  await expect(sec.getByTestId('pre-notice')).toHaveText('Препроцессинг запроса — как на сервере.');
  await expect(now).toHaveText('Сейчас: включена (как на сервере)');
  await page.reload();
  await expect(radio('Как на сервере')).toBeChecked();
  // без модели справки «Включена» недоступна с пояснением, прочие — всегда; действует — нет модели
  await expect(sec.locator('#pre-enabled-note')).toHaveText('«Включена» — после выбора модели справки (выше).');
  await expect(radio('Включена')).toBeDisabled();
  await expect(radio('Выключена')).toBeEnabled();
  await expect(sec.getByTestId('pre-effective')).toContainText('модель для справки не выбрана');

  // модель справки выбрана — «Включена» доступна; действует — с именем подключения
  await addModel(page, { vault: env('E2E_VAULT_LAN'), name: 'E2E справка', tasks: ['preprocess'] });
  await page.reload();
  await expect(radio('Включена')).toBeEnabled();
  await radio('Включена').check();
  await expect(now).toHaveText('Сейчас: включена');
  // подсказки к запросу включены — «Работает: модель …», выключены — «Включён (модель …), но …»
  await expect(sec.getByTestId('pre-effective')).toContainText('модель «E2E справка»');

  // отказ сервера (422) — у поля, выбор и подпись — снова по сохранённому
  await page.route(/\/api\/v1\/auth\/settings$/, (r) =>
    r.request().method() === 'PATCH'
      ? r.fulfill({
          status: 422,
          contentType: 'application/problem+json',
          json: {
            status: 422,
            title: 'Unprocessable Entity',
            detail: 'preprocess.enabled: нужна модель задачи «Справка к запросу агента» — назначьте подключение в models.for.preprocess (Локальные модели)',
          },
        })
      : r.fallback(),
  );
  // щелчок, а не `check()`: отказ (подставлен) возвращает прежний выбор сразу
  await radio('Выключена').click();
  await expect(sec.locator('#pre-enabled-err')).toHaveText(
    'Включить нельзя: модель для справки не выбрана — выберите её в строке «Справка к запросу агента» на вкладке «Локальные модели».',
  );
  await expect(radio('Включена')).toBeChecked();
  await expect(radio('Выключена')).not.toBeChecked();
  await expect(now).toHaveText('Сейчас: включена');
  await page.unroute(/\/api\/v1\/auth\/settings$/);

  // пределы: проверка до отправки — у поля, фокус на нём
  await sec.getByLabel('Шагов поиска').fill('99');
  await sec.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(sec.getByLabel('Шагов поиска')).toHaveAttribute('aria-invalid', 'true');
  await expect(sec.getByLabel('Шагов поиска')).toBeFocused();
  await sec.getByLabel('Шагов поиска').fill('4');
  await sec.getByRole('button', { name: 'Сохранить', exact: true }).click();
  await expect(sec.getByTestId('pre-notice')).toHaveText('Пределы сохранены.');
  await sec.getByRole('button', { name: /^По умолчанию/ }).click();
  await expect(sec.getByTestId('pre-notice')).toHaveText('Пределы — по умолчанию.');

  // сервер без признака трёх положений — прежний флажок
  await page.route('**/api/v1/health', async (route) => {
    const r = await route.fetch();
    const j = await r.json();
    j.features = (j.features ?? []).filter((f: string) => f !== 'preprocess_server_default');
    await route.fulfill({ response: r, json: j });
  });
  await page.reload();
  await expect(sec.getByRole('checkbox', { name: /Включить справку локальной модели/ })).toBeVisible();
  await expect(sec.getByRole('radio', { name: 'Как на сервере' })).toHaveCount(0);
  await expect(sec.getByTestId('pre-now')).toHaveCount(0);
  await page.unroute('**/api/v1/health');
  // вернуть «как на сервере» (прочие файлы видят справку по умолчанию сервера)
  await human(page, 'PATCH', 'auth/settings', { preprocess: { enabled: null } });
  await resetWorks(page);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_old_server_without_feature', async ({ page }) => {
  // сервер старее 0.0.35 (нет `local_models`) — строка о старом сервере, страница не падает
  const problems = watch(page);
  await page.route('**/api/v1/health', async (route) => {
    const r = await route.fetch();
    const j = await r.json();
    j.features = (j.features ?? []).filter((f: string) => f !== 'local_models');
    await route.fulfill({ response: r, json: j });
  });
  await page.goto(`${base()}#/models`);
  await expect(page.getByRole('heading', { name: 'Локальные модели', exact: true })).toBeVisible();
  await expect(page.getByTestId('models-old-server')).toContainText('Сервер старее 0.0.35');
  await expect(page.getByRole('heading', { name: 'Подключения', exact: true })).toHaveCount(0);
  await page.unroute('**/api/v1/health');
  expect(problems, problems.join('\n')).toEqual([]);
});

test('models_admin_user_page', async ({ page }) => {
  const problems = watch(page);
  const member = env('E2E_MEMBER_ID');
  const me = (await (await page.request.get(`${base()}api/v1/auth/me`)).json()) as { user_id: string };
  const users = await human<{ id: string; name: string }[]>(page, 'GET', 'admin/users');
  const login = users.find((u) => u.id === member)!.name;
  await open(page);
  const asked: string[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname.includes('/api/v1/')) asked.push(`${r.method()} ${u.pathname.replace(/^.*\/api\/v1\//, '')}${u.search}`);
  });
  // выбор пользователя — его страница: адрес `?user=`, запросы настроек, токенов, журнала — его
  const who = page.getByLabel('Пользователь', { exact: true });
  await expect(who).toHaveValue(me.user_id);
  await who.selectOption(member);
  await expect(page).toHaveURL(new RegExp(`#/models\\?user=${member}$`));
  await expect(page.getByRole('heading', { name: `Локальные модели: ${login}`, exact: true })).toBeVisible();
  await expect(page.getByTestId('models-viewing')).toContainText(`Страница пользователя ${login}`);
  await expect(page.getByTestId('works-limit')).toContainText('Предел пользователя');
  await expect.poll(() => asked.filter((a) => a.startsWith('GET ')).sort()).toEqual(
    expect.arrayContaining([`GET admin/users/${member}/settings`, `GET works/usage?user=${member}`, `GET works/calls?days=7&user=${member}`]),
  );
  // своих настроек страница пользователя не читает
  expect(asked.filter((a) => a === 'GET auth/settings')).toEqual([]);
  // ссылка «Внутренние работы» у задач — тоже его
  await expect(page.getByTestId('models-mode-probes').getByRole('link')).toHaveAttribute('href', `#/works?user=${member}`);
  // правка администратора — путём пользователя (`PATCH admin/users/{id}/settings` с `models`), свои
  // настройки не трогаются (рецензия T13д, Minor 8): тот же выбор модели у задачи — одна правка
  const edits: { path: string; body: unknown }[] = [];
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (r.method() === 'PATCH' && u.pathname.includes('/api/v1/')) edits.push({ path: u.pathname.replace(/^.*\/api\/v1\//, ''), body: r.postDataJSON() });
  });
  const tidy = page.getByTestId('models-for-tidy');
  const was = await tidy.inputValue();
  await tidy.selectOption(was);
  await expect.poll(() => edits.length).toBe(1);
  expect(edits[0]).toEqual({ path: `admin/users/${member}/settings`, body: { models: { for: { tidy: was || null } } } });
  await expect(task(page, 'tidy').getByRole('status')).toContainText(was ? 'Модель задачи — «' : 'Модель задачи не выбрана.');
  await expect(tidy).toHaveValue(was);
  // своя страница — по ссылке
  await page.getByRole('link', { name: 'Свои локальные модели', exact: true }).click();
  await expect(page).toHaveURL(/#\/models$/);
  await expect(page.getByRole('heading', { name: 'Локальные модели', exact: true })).toBeVisible();
  await expect(page.getByTestId('models-viewing')).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});
