// Общая веб-сессия администратора для сценариев, которые не проверяют сам вход:
// вход по паролю ограничен 5 попытками в минуту на IP (ТЗ §11), поэтому global-setup
// входит один раз и сохраняет cookie в состояние браузера Playwright.
import { fileURLToPath } from 'node:url';

export const ADMIN_STATE = fileURLToPath(new URL('../../.tmp/e2e/admin-state.json', import.meta.url));
export const GUEST_STATE = fileURLToPath(new URL('../../.tmp/e2e/guest-state.json', import.meta.url));

// Workers have different PIDs. Use the directory the server actually opened.
export function serverData(): string {
  const dir = process.env.E2E_SERVER_DATA;
  if (!dir) throw new Error('E2E_SERVER_DATA missing from global setup');
  return dir;
}
