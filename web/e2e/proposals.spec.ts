// «Кандидаты в Rules» (M7.3, спецификация §6.9 п. 3, §6.7 пп. 4–5; с M7.5 — вкладка «Правила»
// страницы «Предложения», §8.8 п. 1, уборка — proposals-tidy.spec.ts): кандидат агента (`POST
// /proposals` по токену) — в списке и карточке (`JournalSplit`): путь, текст, довод, автор;
// «Добавить в Rules» (M7.7, решение 185; было «Принять») — окно «Добавить правило» с правкой пути и
// текста, суммой Rules в дайджесте и приростом, под кнопкой — «~N токенов в каждой сессии»; после
// решения в «ждут решения» карточка закрывается, вверху списка — строка статуса (решение 186);
// «Не добавлять» — окно с причиной; «Дописать в «<правило>»» — к пересекающемуся правилу (M7.7);
// метка дерева «кандидаты: N» у Rules и «Кандидаты N» в шапке — одно число, после решения — новое.
import { expect, test, type Page } from '@playwright/test';
import { pageSnapshots } from './page-snaps';
import { agent, explainByModel, human, mockExplains, resetWorks } from './seed-internal';
import { ADMIN_STATE } from './session';

const env = (k: string) => {
  const v = process.env[k];
  if (!v) throw new Error(`${k} не задан (global-setup)`);
  return v;
};
const base = () => env('E2E_BASE_URL');
const stamp = () => Date.now().toString(36);

test.use({ storageState: ADMIN_STATE });
test.describe.configure({ mode: 'serial' });

pageSnapshots('proposals', () => `#/proposals/${process.env.E2E_PROPOSAL_FORMS}`);

function watch(page: Page): string[] {
  const problems: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
  });
  page.on('pageerror', (e) => problems.push(e.message));
  page.on('response', (r) => {
    const path = new URL(r.url()).pathname;
    const expected = (r.status() === 401 && path.endsWith('/api/v1/auth/me')) || (r.status() === 404 && path.endsWith('/favicon.ico'));
    if (r.status() >= 400 && !expected) problems.push(`HTTP ${r.status()} ${r.request().method()} ${path}`);
  });
  return problems;
}

/** Кандидат агента: путь Rules, текст правила, довод. */
async function candidate(path: string, content: string): Promise<string> {
  const r = await agent<{ proposal: string }>('POST', 'proposals', {
    type: 'rule',
    path,
    content,
    reason: 'Повторялось в нескольких проектах подряд — это поведение агента, а не факт одного проекта.',
  });
  return r.proposal;
}

const card = (page: Page) => page.getByRole('article', { name: 'Карточка кандидата' });

test('proposals_rule_accept_creates_note', async ({ page }) => {
  const problems = watch(page);
  const path = `e2e/итог-${stamp()}`;
  const content = 'Заканчивая задачу, пиши итог одной строкой: что сделано и что осталось.';
  const id = await candidate(path, content);
  await page.goto(`${base()}#/proposals`);
  // M7.5 (§8.8 п. 1): страница «Предложения», кандидаты в Rules — вкладка «Правила»
  await expect(page.getByRole('heading', { name: 'Предложения', exact: true })).toBeVisible();
  await expect(page.getByRole('tab', { name: /^Правила/ })).toHaveAttribute('aria-selected', 'true');
  // список: путь, начало текста, автор — агент
  const row = page.locator(`li[data-proposal="${id}"]`);
  await expect(row).toContainText(`rules:/${path}`);
  await expect(row).toContainText('агент');
  await row.getByRole('button', { name: `rules:/${path}` }).click();
  // карточка на виду: заголовок в фокусе, ряд решения — под шапкой
  await expect(card(page)).toBeVisible();
  await expect(card(page).getByRole('heading', { name: `rules:/${path}` })).toBeFocused();
  await expect(card(page).getByTestId('proposal-status')).toHaveText('ждёт решения');
  await expect(card(page).getByTestId('proposal-content')).toHaveText(content);
  await expect(card(page)).toContainText('Повторялось в нескольких проектах подряд');
  // под кнопкой — последствие: правило в каждой сессии всех проектов, ~N токенов
  await expect(card(page).getByTestId('rule-add-consequence')).toHaveText(/^правило будет в каждой сессии всех ваших проектов: ~\d+ токен/);

  // «Добавить в Rules»: окно с правкой пути и текста, сумма Rules и прирост
  await card(page).getByRole('button', { name: 'Добавить в Rules', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Добавить правило', exact: true });
  await expect(d).toBeVisible();
  await expect(d.getByLabel('Путь в Rules')).toBeFocused();
  await expect(d.getByLabel('Путь в Rules')).toHaveValue(path);
  await expect(d.getByLabel('Текст правила')).toHaveValue(content);
  const tokens = await d.getByTestId('proposal-tokens').innerText();
  const m = /^Rules в каждой сессии: ([\d ]+) → ([\d ]+) токен(?:а|ов)? \(\+([\d ]+)\)/.exec(tokens);
  expect(m, tokens).not.toBeNull();
  const n = (s: string) => Number(s.replace(/ /g, ''));
  expect(n(m![2])).toBeGreaterThan(n(m![1]));
  expect(n(m![2]) - n(m![1])).toBe(n(m![3]));
  // правка пути — человек вправе
  const finalPath = `${path}-принято`;
  await d.getByLabel('Путь в Rules').fill(finalPath);
  await d.getByRole('button', { name: 'Добавить в Rules', exact: true }).click();
  await expect(d).toBeHidden();
  // в «ждут решения» карточка закрывается, вверху списка — строка статуса (решение 186)
  await expect(card(page)).toHaveCount(0);
  await expect(page.getByTestId('proposals-status')).toHaveText(`Добавлено в Rules: rules:/${finalPath}.`);
  await expect(page.locator(`li[data-proposal="${id}"]`)).toHaveCount(0);
  // заметка Rules — по правленому пути, от человека, с происхождением в истории
  const note = await agent<{ node: { id: string; path: string }; content: string }>(
    'GET',
    `nodes/by-path?space=rules&path=${encodeURIComponent(finalPath)}&format=json`,
  );
  expect(note.content).toContain('Заканчивая задачу, пиши итог одной строкой');
  const p = await agent<{ status: string; result_ref: string }>('GET', `proposals/${id}`);
  expect(p.status).toBe('accepted');
  expect(p.result_ref).toBe(`n:${note.node.id}`);
  // в «принятых» — карточка «принят» со ссылкой на заметку; ссылка ведёт на неё
  await page.getByLabel('Статус кандидатов').selectOption('accepted');
  await page.locator(`li[data-proposal="${id}"]`).getByRole('button').first().click();
  await expect(card(page).getByTestId('proposal-status')).toHaveText('принят');
  const link = card(page).getByRole('link', { name: `n:${note.node.id}` });
  await expect(link).toBeVisible();
  await link.click();
  await expect(page).toHaveURL(new RegExp(`/s/rules/n/${note.node.id}$`));
  expect(problems, problems.join('\n')).toEqual([]);
});

test('proposals_decline', async ({ page }) => {
  const problems = watch(page);
  const path = `e2e/отклонить-${stamp()}`;
  const id = await candidate(path, 'Перед каждым ответом перечитывай весь журнал проекта целиком, без исключений.');
  await page.goto(`${base()}#/proposals/${id}`);
  await expect(card(page)).toBeVisible();
  await card(page).getByRole('button', { name: 'Не добавлять', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Не добавлять в Rules', exact: true });
  await expect(d.getByLabel('Причина')).toBeFocused();
  await d.getByLabel('Причина').fill('слишком дорого для каждой сессии');
  await d.getByRole('button', { name: 'Не добавлять', exact: true }).click();
  await expect(d).toBeHidden();
  // карточка закрыта, строка статуса над списком, кандидата в «ждут решения» нет
  await expect(card(page)).toHaveCount(0);
  await expect(page.getByTestId('proposals-status')).toHaveText(`Не добавлено: rules:/${path}.`);
  const p = await agent<{ status: string; decision_note: string | null }>('GET', `proposals/${id}`);
  expect(p).toMatchObject({ status: 'declined', decision_note: 'слишком дорого для каждой сессии' });
  await expect(page.locator(`li[data-proposal="${id}"]`)).toHaveCount(0);
  // в «отклонённых» — есть; карточка там — с новым статусом и причиной
  await page.getByLabel('Статус кандидатов').selectOption('declined');
  await expect(page.locator(`li[data-proposal="${id}"]`)).toContainText('отклонён');
  await page.locator(`li[data-proposal="${id}"]`).getByRole('button').first().click();
  await expect(card(page).getByTestId('proposal-status')).toHaveText('отклонён');
  await expect(card(page)).toContainText('слишком дорого для каждой сессии');
  await expect(card(page).getByRole('button', { name: 'Добавить в Rules', exact: true })).toHaveCount(0);
  expect(problems, problems.join('\n')).toEqual([]);
});

test('tree_rules_candidates_label', async ({ page }) => {
  const problems = watch(page);
  const before = (await agent<{ rules: number }>('GET', 'proposals/counts')).rules;
  const a = await candidate(`e2e/метка-a-${stamp()}`, 'Короткие ответы человеку — сначала вывод, затем подробности по запросу.');
  await candidate(`e2e/метка-b-${stamp()}`, 'Не повторяй человеку то, что он только что сказал: сразу к делу.');
  const me = (await (await page.request.get(`${base()}api/v1/auth/me`)).json()) as { user_id: string };
  await page.goto(`${base()}#/u/${me.user_id}`);
  const tree = page.locator('nav[aria-label="Дерево заметок"]');
  // у Rules своего пользователя — «кандидаты: N» (как «запросы: N» у решений), в шапке — то же число
  const label = tree.getByRole('link', { name: `кандидаты: ${before + 2}` });
  await expect(label).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Разделы' }).getByTestId('candidates-count')).toHaveText(String(before + 2));
  // решение из WebUI — число перечитывается (`changesCounts`), без перезагрузки
  await label.click();
  await expect(page).toHaveURL(/#\/proposals$/);
  await page.locator(`li[data-proposal="${a}"]`).getByRole('button').first().click();
  await card(page).getByRole('button', { name: 'Не добавлять', exact: true }).click();
  await page.getByRole('dialog', { name: 'Не добавлять в Rules' }).getByRole('button', { name: 'Не добавлять', exact: true }).click();
  await expect(page.getByTestId('proposals-status')).toContainText('Не добавлено');
  await expect(page.getByRole('navigation', { name: 'Разделы' }).getByTestId('candidates-count')).toHaveText(String(before + 1));
  await expect(tree.getByRole('link', { name: `кандидаты: ${before + 1}` })).toBeVisible();
  expect(problems, problems.join('\n')).toEqual([]);
});

test('proposals_rule_overlap_append_to', async ({ page }) => {
  const problems = watch(page);
  const run = stamp();
  // правило Rules человека и кандидат, который с ним пересекается по словам (доработка 14)
  const rulePath = `e2e/процессы-${run}`;
  const { id: node } = await human<{ id: string }>(page, 'POST', 'nodes', {
    space: 'rules',
    path: rulePath,
    kind: 'note',
    content: `# Процессы владельца ${run}\n\nПроцессы владельца (игры, редакторы) не завершай: занятый файл обходи, а не убивай процесс.`,
  });
  const id = await candidate(`e2e/свои-процессы-${run}`, 'Свои процессы: не завершай чужие процессы владельца; занятый файл обходи.');
  await page.goto(`${base()}#/proposals/${id}`);
  const c = card(page);
  const ov = c.getByTestId('rule-overlap');
  await expect(ov).toContainText(`rules:/${rulePath}`);
  await expect(ov).toContainText(/общие слова|похоже по смыслу|тот же заголовок/);
  // «Дописать в «<правило>»»: окно без пути, текст правится
  await ov.getByRole('button', { name: `Дописать в «${rulePath}»`, exact: true }).click();
  const d = page.getByRole('dialog', { name: `Дописать в «${rulePath}»`, exact: true });
  await expect(d.getByLabel('Что дописать')).toBeFocused();
  await expect(d.getByLabel('Путь в Rules')).toHaveCount(0);
  await d.getByLabel('Что дописать').fill('Свои долгие прогоны чужих проектов тоже не завершай.');
  await d.getByRole('button', { name: 'Дописать в правило', exact: true }).click();
  await expect(d).toBeHidden();
  await expect(page.getByTestId('proposals-status')).toHaveText(`Дописано в правило rules:/${rulePath}.`);
  const p = await agent<{ status: string; result_ref: string; decision_note: string }>('GET', `proposals/${id}`);
  expect(p).toMatchObject({ status: 'accepted', result_ref: `n:${node}`, decision_note: `дописано в rules:/${rulePath}` });
  const n = await agent<{ content: string }>('GET', `nodes/by-path?space=rules&path=${encodeURIComponent(rulePath)}&format=json`);
  expect(n.content.trim().endsWith('Свои долгие прогоны чужих проектов тоже не завершай.')).toBe(true);
  expect(problems, problems.join('\n')).toEqual([]);
});

// M7.7 (§13.4, решение 187): «Объяснить» кандидата в Rules подставной моделью — объяснение в
// карточке с подписью модели; повторное открытие карточки — сохранённое, без обращения.
test('proposals_rule_explain_model', async ({ page }) => {
  const problems = watch(page);
  const id = await candidate(`e2e/объяснить-${stamp()}`, 'Прежде чем менять общий код, найди все места, где он вызывается.');
  await explainByModel(page);
  try {
    await page.goto(`${base()}#/proposals/${id}`);
    const block = card(page).getByTestId('explain');
    await expect(block.getByTestId('explain-hint')).toHaveText('Объяснит модель e2e-mock.');
    const before = await mockExplains();
    await block.getByRole('button', { name: 'Объяснить', exact: true }).click();
    await expect(block.getByTestId('explain-caption')).toContainText('Объяснение модели e2e-mock — проверьте');
    expect(await mockExplains()).toBe(before + 1);
    await expect(block.getByTestId('explain-text')).toContainText('Совет');
    await expect(block.getByRole('button', { name: 'Объяснить заново', exact: true })).toBeVisible();
    // карточка открыта заново — сохранённое объяснение, обращения нет
    await page.goto(`${base()}#/proposals`);
    await page.goto(`${base()}#/proposals/${id}`);
    await expect(card(page).getByTestId('explain-caption')).toContainText('Объяснение модели e2e-mock — проверьте');
    expect(await mockExplains()).toBe(before + 1);
    expect(problems, problems.join('\n')).toEqual([]);
  } finally {
    // кандидат закрыть: открытых после сценария нет (числа шапки и дерева сверяют другие спеки)
    await human(page, 'POST', `proposals/${id}/decline`, {}).catch(() => undefined);
    await resetWorks(page);
  }
});