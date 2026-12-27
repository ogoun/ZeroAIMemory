// E2E WebUI: установленный Microsoft Edge (браузеры Playwright не скачиваются),
// сервер — release zam-server на 0.0.0.0, страница открывается по LAN-IP (не secure context).
import { defineConfig } from '@playwright/test';
import { fileURLToPath } from 'node:url';

const tmp = fileURLToPath(new URL('../../.tmp/e2e/', import.meta.url));

export default defineConfig({
  testDir: '.',
  outputDir: `${tmp}test-results`,
  globalSetup: './global-setup.ts',
  reporter: 'list',
  workers: 1,
  timeout: 60_000,
  use: {
    channel: 'msedge',
    storageState: `${tmp}guest-state.json`,
    launchOptions: {
      args: [
        ...(process.env.E2E_CPU ? ['--disable-gpu'] : []),
        // Exercise plain HTTP without exposing a test server on the LAN.
        ...(process.env.E2E_HOST === '127.0.0.1'
          ? ['--host-resolver-rules=MAP memory-http.test 127.0.0.1', '--no-proxy-server']
          : []),
      ],
    },
    headless: true,
    trace: 'retain-on-failure',
  },
});
