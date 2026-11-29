// Данные аудита вёрстки с длинными неразрывными строками (M7.7, задача 1б, решение 222): путь
// 60+ символов, ULID-ссылки, длинный URL — в заголовке и «Дальше» задачи (общая с подзадачами —
// ряд прогресса), в блокере, в заголовке и тексте insight, в changelog, идее и вопросе; решение с
// длинным неразрывным словом в имени и пользователь с длинным логином. Своё решение: числа и
// списки прочих спек (решение E2E, Knowledge) не меняются. Страницы — `layout.spec.ts`.
import type { AdminCall } from './seed';

/** Решение «Вёрстка E2E». */
export const LAYOUT_GUID = '0e2e0000-0000-4000-8000-000000000077';
/** Путь без пробелов (80+ символов). */
export const LONG_PATH = 'docs/research/2026-11-28-agents-integration-matrix-with-a-very-long-file-name-without-spaces.md';
/** ULID-ссылки записей. */
export const LONG_REF_K = 'k:01M8H7M5CMEN38PX7HD0DH9HJK';
export const LONG_REF_I = 'i:01M8H8SRZZEPNR9ADV4ZP5YD67';
/** URL без пробелов (100+ символов). */
export const LONG_URL =
  'https://example.com/very/long/path/without/spaces/0123456789abcdefghijklmnopqrstuvwxyz?query=parameter_value_without_spaces';
/** Имя решения с неразрывным словом. */
export const LAYOUT_NAME = 'Вёрстка E2E crates/zam-server/src/api/recall/very_long_module_name_without_any_spaces.rs';
/** Логин пользователя (длинный, без пробелов). */
export const LONG_LOGIN = 'e2e-layout-very-long-user-login-without-spaces-0123456789';

interface Rec {
  id: string;
  rev: number;
}

async function call<T>(base: string, token: string, method: string, path: string, body?: unknown, headers: Record<string, string> = {}): Promise<T> {
  const r = await fetch(`${base}api/v1/${path}`, {
    method,
    headers: { Authorization: `Bearer ${token}`, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }), ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!r.ok) throw new Error(`${method} ${path}: HTTP ${r.status} ${await r.text()}`);
  return (await r.json()) as T;
}

/** Решение, записи и пользователь аудита вёрстки (токен администратора; `admin` — сессия для
 * `/admin/*`, как у прочих seed-функций). */
export async function seedLayout(
  base: string,
  token: string,
  admin: AdminCall,
): Promise<void> {
  const post = <T>(path: string, body: unknown) => call<T>(base, token, 'POST', path, body);
  await post('solutions', { agent_solution_id: LAYOUT_GUID, name: LAYOUT_NAME });
  const sp = `spaces/${LAYOUT_GUID}/entries`;
  const parent = await post<Rec>(sp, {
    kind: 'task',
    title: `M8 «Другие агенты»: ${LONG_PATH} (${LONG_REF_K})`,
    body: `Исследование — ${LONG_PATH}; ссылка ${LONG_URL}.`,
    data: { next_step: `исследование готово (${LONG_PATH}, ${LONG_REF_I}); источник ${LONG_URL}; дальше — ${LONG_REF_K}` },
  });
  for (const [i, title] of [`Шаг ${LONG_PATH}`, `Шаг ${LONG_REF_I}`, `Шаг ${LONG_URL}`].entries()) {
    const k = await post<Rec>(sp, { kind: 'task', title, body: '' });
    await post('edges', { src: `e:${k.id}`, type: 'part_of', dst: `e:${parent.id}` });
    if (i === 0) await call(base, token, 'PATCH', `entries/${k.id}`, { status: 'done' }, { 'If-Match': `"${k.rev}"` });
  }
  const blocked = await post<Rec>(sp, { kind: 'task', title: `Ждёт ${LONG_URL}`, body: '', data: { next_step: LONG_PATH } });
  await call(base, token, 'PATCH', `entries/${blocked.id}`, { status: 'blocked', blocked_by: `${LONG_REF_K} ${LONG_PATH}` }, {
    'If-Match': `"${blocked.rev}"`,
  });
  await post(sp, {
    kind: 'insight',
    title: `Путь ${LONG_PATH} и ссылка ${LONG_REF_K}`,
    body: `Подробности: ${LONG_URL} и ${LONG_PATH}.`,
    area: 'area-without-spaces-0123456789abcdefghij',
    data: { kind: 'gotcha' },
    force: true,
  });
  await post(sp, { kind: 'changelog', title: `Перенос ${LONG_PATH}`, body: `См. ${LONG_URL}.`, area: 'web', data: { kind: 'docs' } });
  await post(sp, { kind: 'idea', title: `Идея ${LONG_PATH}`, body: `Замысел: ${LONG_URL}.`, data: { origin: 'human' } });
  await post(sp, { kind: 'question', title: `Вопрос ${LONG_REF_I} ${LONG_PATH}?`, body: `Нужен ответ: ${LONG_URL}.` });
  await admin('POST', 'admin/users', { name: LONG_LOGIN });
}
