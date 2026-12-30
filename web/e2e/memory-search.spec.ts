import { expect, test } from '@playwright/test';
import { ADMIN_STATE } from './session';
import { SOLUTION_GUID, SOLUTION_NAME } from './seed';

test.use({ storageState: ADMIN_STATE });

test('search dialog uses root and project scope, links and Esc', async ({ page }) => {
  await page.goto(process.env.E2E_BASE_URL!);
  const tree = page.locator('nav.tree');
  const root = tree.locator('.memory-link').first();
  await root.click();
  const dialog = page.locator('dialog.memory-search');
  const question = dialog.locator('textarea');
  await expect(question).toBeFocused();
  await expect(dialog.locator('#memory-scope')).toContainText('Human');
  const send = async (query: string) => {
    const response = page.waitForResponse(r => r.url().endsWith('/search/dialog'));
    await question.fill(query);
    await question.press('Enter');
    const result = await response;
    expect(result.status()).toBe(200);
    return result.request().postDataJSON();
  };
  expect(await send('callout')).toEqual({ query: 'callout' });
  await expect(dialog.locator('a.source').first()).toHaveAttribute('href', /knowledge/i);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(root).toBeFocused();
  await root.click();
  await expect(dialog.locator('a.source').first()).toHaveAttribute('href', /knowledge/i);
  await dialog.getByLabel('Режим поиска').selectOption({label:'Найти запись'});
  await dialog.getByLabel('Human',{exact:true}).uncheck();
  expect(await send('callout')).toEqual({query:'callout',links_only:true,exclude_human:true});
  await expect(dialog.locator('a.source').first()).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  // Reopening a narrower search must not restore results with Human included.
  const refreshed=page.waitForRequest(r=>r.url().endsWith('/search/dialog'));
  await root.click();
  await expect(dialog.getByLabel('Human',{exact:true})).not.toBeChecked();
  expect((await refreshed).postDataJSON()).toEqual({query:'callout',links_only:true,exclude_human:true});
  await expect(dialog.locator('a.source').first()).toBeVisible();
  await expect(dialog.getByLabel('Режим поиска').locator('option:checked')).toHaveText('Найти запись');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  await tree.getByRole('button', { name: /^Solutions/ }).first().click();
  await tree.getByRole('button', { name: new RegExp('^' + SOLUTION_NAME) }).first().click();
  await expect(page.locator('.start select')).toHaveValue(SOLUTION_GUID);
  await expect(page.locator('.start .cards')).toHaveAttribute('aria-busy','false');
  await expect(page.locator('.start [role=alert]')).toHaveCount(0);
  await tree.locator('.memory-link').nth(1).click();
  await expect(dialog.locator('#memory-scope')).toHaveText(SOLUTION_NAME);
  await page.setViewportSize({ width: 390, height: 800 });
  expect(await send('CRLF')).toEqual({ query: 'CRLF', solution: SOLUTION_GUID });
  await expect(dialog.locator('a.source').first()).toHaveAttribute('href', new RegExp(SOLUTION_GUID));
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth && el.clientWidth <= innerWidth)).toBe(true);
  await dialog.locator('header button').click();
  await expect(dialog).toHaveCount(0);
  const note=process.env.E2E_NOTE_SECOND!;
  await page.goto(process.env.E2E_BASE_URL!+'/#/source/n%3A'+note);
  await expect(page).toHaveURL(new RegExp('/s/knowledge/n/'+note+'$'));
});
