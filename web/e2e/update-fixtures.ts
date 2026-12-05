// Подмена ответов страницы «Администрирование → Обновление» (M8.9 §7, §5.4; решение контроллера
// задачи 7): состояния, которых настоящий сервер e2e дать не может (`ZAM_UPDATE__CHECK=false`,
// запуск из консоли) — доступная версия, кнопка, ход задачи с опросом, «сервер перезапускается…»,
// итог задачи, отметка в меню — ответами `page.route` на `GET /api/v1/admin/update`. Поддельного
// API выпусков в global-setup нет: иначе менялся бы вид меню во всех прочих e2e и снимках.
// Общий модуль `update.spec.ts`, строки окна «Обновить сервер» (`form-cases.ts`) и аудита вёрстки
// (`layout.spec.ts`).
import type { Page } from '@playwright/test';

/** `status.json` задачи обновления (`job` ответа). */
export interface FixJob {
  job: string;
  from: string;
  to: string;
  state: string;
  started_at: string;
  updated_at: string;
  message: string | null;
  error: string | null;
  /** Имя копии перед обновлением (нет поля — копии не было). */
  backup?: string | null;
}

/** Машина и её клиент `zam` (`clients` ответа). */
export interface FixClient {
  machine: string;
  version: string;
  platform: string;
  last_seen: string;
}

/** Ответ `GET /admin/update` (`docs/api-compat.md`, раздел «Обновление сервера»). */
export interface FixView {
  current: string;
  platform: string;
  flavor: string;
  mode: { kind: 'systemd' | 'windows' | 'console'; service: string | null; can_apply: boolean; reason: string | null };
  check: { enabled: boolean; checked_at: string | null; next_at: string | null; error: string | null };
  available: {
    version: string;
    published_at: string | null;
    html_url: string;
    notes: string;
    asset: { name: string; size: number };
  } | null;
  newer_without_asset: string | null;
  newer_missing?: 'no_asset' | 'no_sums' | null;
  job: FixJob | null;
  clients: FixClient[];
}

/** Версия сервера подмены и доступный выпуск. */
export const FIX_CURRENT = '0.0.33-m8.9';
export const FIX_NEXT = '0.0.99-e2e';

/** Текст выпуска — чужое содержимое: разметка Markdown и HTML должны остаться текстом. */
export const FIX_NOTES =
  '## Что нового\n\n- **жирный** пункт <b>не жирный</b> <img src="x" onerror="window.__zamXss = 1">\n- строка с `кодом`';

/** Момент `mins` минут назад в формате API (UTC). */
export const ago = (mins: number): string => new Date(Date.now() - mins * 60_000).toISOString();

/** Задача обновления `FIX_CURRENT → FIX_NEXT` в состоянии `state`. */
export function fixJob(state: string, over: Partial<FixJob> = {}): FixJob {
  return {
    job: '01M8ZE2E0000000000000UPD01',
    from: FIX_CURRENT,
    to: FIX_NEXT,
    state,
    started_at: ago(2),
    updated_at: ago(1),
    message: null,
    error: null,
    ...over,
  };
}

/** Ответ служба systemd с кнопкой и доступной версией; `over` — поля поверх. */
export function fixView(over: Partial<FixView> = {}): FixView {
  return {
    current: FIX_CURRENT,
    platform: 'linux-x64',
    flavor: 'cpu',
    mode: { kind: 'systemd', service: 'zam-server', can_apply: true, reason: null },
    check: { enabled: true, checked_at: ago(30), next_at: new Date(Date.now() + 5 * 3_600_000).toISOString(), error: null },
    available: {
      version: FIX_NEXT,
      published_at: '2026-12-10T09:00:00.000000Z',
      html_url: `https://github.com/example/zeroaimemory/releases/tag/v${FIX_NEXT}`,
      notes: FIX_NOTES,
      asset: { name: `zam-server-${FIX_NEXT}-linux-x64-cpu.tar.gz`, size: 104_857_600 },
    },
    newer_without_asset: null,
    job: null,
    clients: [],
    ...over,
  };
}

/** Ответ подмены: вид страницы, сетевой сбой (`'abort'`), повисший запрос без ответа (`'hang'`:
 * сервер принял соединение и молчит) или код отказа (`503`). */
export type FixReply = FixView | 'abort' | 'hang' | number;

/**
 * `GET /api/v1/admin/update` (и отметка меню оболочки, и страница) — ответ `reply()` на каждый
 * запрос (функция: опрос получает следующий ответ сценария). Возвращает счётчик запросов.
 */
export async function routeUpdate(page: Page, reply: () => FixReply): Promise<() => number> {
  let gets = 0;
  await page.route(/\/api\/v1\/admin\/update$/, async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    gets++;
    const r = reply();
    if (r === 'abort') return route.abort('connectionrefused');
    // запрос остаётся без ответа: его прерывает только срок опроса страницы
    if (r === 'hang') return;
    if (typeof r === 'number') {
      return route.fulfill({
        status: r,
        contentType: 'application/problem+json',
        body: JSON.stringify({ type: '/problems/busy', title: 'Service Unavailable', status: r, detail: 'сервер останавливается' }),
      });
    }
    return route.fulfill({ json: r });
  });
  return () => gets;
}
