// Общая веб-сессия администратора для сценариев, которые не проверяют сам вход:
// вход по паролю ограничен 5 попытками в минуту на IP (ТЗ §11), поэтому global-setup
// входит один раз и сохраняет cookie в состояние браузера Playwright.
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';

export const ADMIN_STATE = fileURLToPath(new URL('../../.tmp/e2e/admin-state.json', import.meta.url));
export const GUEST_STATE = fileURLToPath(new URL('../../.tmp/e2e/guest-state.json', import.meta.url));

// Workers have different PIDs. Use the directory the server actually opened.
export function serverData(): string {
  const dir = process.env.E2E_SERVER_DATA;
  if (!dir) throw new Error('E2E_SERVER_DATA missing from global setup');
  return dir;
}

// Loopback IPs are secure contexts in Chromium. Only the test browser maps
// this reserved .test name to our server. The API fixture stays on loopback.
export async function plainHttpUrl(page: Page, url: string): Promise<string> {
  const target = new URL(url);
  if (process.env.E2E_HOST !== '127.0.0.1' || target.hostname !== '127.0.0.1') return url;
  const context = page.context();
  const cookies = await context.cookies(target.origin);
  target.hostname = 'memory-http.test';
  await context.addCookies(cookies.map((cookie) => ({ ...cookie, domain: target.hostname })));
  await page.addInitScript(() => {
    if (location.hostname === 'memory-http.test') {
      localStorage.setItem('zero.appearance.v1', JSON.stringify({ language: 'ru' }));
    }
  });
  return target.href;
}
