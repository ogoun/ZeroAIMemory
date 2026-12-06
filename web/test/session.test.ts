// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Сессия WebUI (M8.10 §17.6б, `web/src/lib/session.ts`) с поддельными `fetch`, перезагрузкой и
// каналом вкладок: повтор записи после 403 `/problems/csrf` (п. 3), перезагрузка при входе
// другого пользователя (п. 3–4), сигнал `lost` на 401 (п. 5), восстановление входа при старте —
// экран входа только на 401 (п. 6), сообщения канала без секретов (п. 4).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ApiError } from '../src/lib/apiError.ts';
import {
  CSRF_PROBLEM,
  bootRetryMs,
  csrfToken,
  forget,
  hasSession,
  listen,
  onSessionChange,
  restore,
  sameUser,
  send,
  setSessionEnv,
  signIn,
  type SessionEvent,
  type SessionMessage,
} from '../src/lib/session.ts';

const CSRF_TEXT = 'Страница устарела: вход в этом браузере сменился — обновите страницу';

interface Call {
  method: string;
  url: string;
  headers: Record<string, string>;
  body: unknown;
}

const json = (status: number, body: unknown, type = 'application/json') =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': type } });
const problem = (status: number, type: string, detail: string) =>
  json(status, { type, title: detail, status, detail }, 'application/problem+json');
const csrfProblem = () => problem(403, CSRF_PROBLEM, CSRF_TEXT);
const me = (user_id: string, csrf: string, kind: 'admin' | 'user' = 'user') => ({
  kind,
  login: user_id,
  name: user_id,
  user_id,
  must_change_password: false,
  csrf,
});

/** Отложенное значение: тест решает, когда ответить или чего дождаться. */
function deferred<T = void>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

/** Дать дойти до конца цепочкам промисов (без ожидания по часам). */
const settle = async () => {
  for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r));
};

/**
 * Поддельное окружение `session.ts`: ответ на запрос — `answer(call)` (исключение — сбой сети),
 * вызовы — по порядку, перезагрузки — счётчиком и обещанием, канал — отправленные сообщения и
 * доставка сообщения «из другой вкладки».
 */
function fake(answer: (c: Call) => Response | Promise<Response>) {
  const calls: Call[] = [];
  const posted: SessionMessage[] = [];
  const events: SessionEvent[] = [];
  let reloads = 0;
  let reloaded = deferred();
  let deliver: (d: unknown) => void = () => assert.fail('канал не слушают');
  setSessionEnv({
    fetch: async (url, init) => {
      const c: Call = {
        method: String(init.method),
        url,
        headers: { ...(init.headers as Record<string, string> | undefined) },
        body: init.body,
      };
      calls.push(c);
      return answer(c);
    },
    reload: () => {
      reloads++;
      reloaded.resolve();
      reloaded = deferred();
    },
    channel: () => ({
      post: (m) => posted.push(m),
      listen: (cb) => (deliver = cb),
    }),
  });
  onSessionChange((e) => events.push(e));
  return {
    calls,
    posted,
    events,
    reloads: () => reloads,
    reloaded: () => reloaded.promise,
    deliver: (d: unknown) => deliver(d),
    seen: () => calls.map((c) => `${c.method} ${c.url}`),
  };
}

const isMe = (c: Call) => c.method === 'GET' && c.url === 'api/v1/auth/me';
const write = (body: string) => ({ headers: { 'Content-Type': 'application/json' }, body });

test('request_retries_once_on_csrf_problem', async () => {
  // токен c1 устарел (вход в другой вкладке), у сессии теперь c2
  let session = me('u1', 'c1');
  const f = fake((c) => {
    if (isMe(c)) return json(200, session);
    return c.headers['X-CSRF-Token'] === session.csrf ? json(201, { id: 'e1' }) : csrfProblem();
  });
  assert.deepEqual(await restore(), me('u1', 'c1'));
  session = me('u1', 'c2');
  const body = JSON.stringify({ kind: 'task', title: 'Задача' });
  const r = await send('POST', 'spaces/s/entries', write(body));
  assert.equal(r.status, 201);
  assert.deepEqual(f.seen(), [
    'GET api/v1/auth/me',
    'POST api/v1/spaces/s/entries',
    'GET api/v1/auth/me',
    'POST api/v1/spaces/s/entries',
  ]);
  // повтор — с новым заголовком CSRF, тем же телом и прочими заголовками
  assert.equal(f.calls[1].headers['X-CSRF-Token'], 'c1');
  assert.equal(f.calls[3].headers['X-CSRF-Token'], 'c2');
  assert.equal(f.calls[3].headers['Content-Type'], 'application/json');
  assert.equal(f.calls[3].body, body);
  // чтение входа — без CSRF; вкладка приняла новый токен
  assert.equal(f.calls[2].headers['X-CSRF-Token'], undefined);
  assert.equal(csrfToken(), 'c2');
  assert.equal(f.reloads(), 0);
  assert.deepEqual(f.events, []);
});

test('request_retry_is_single_and_shared', async () => {
  // повторный 403 `/problems/csrf` после повтора — ошибка с текстом сервера, третьей попытки нет
  const f = fake((c) => (isMe(c) ? json(200, me('u1', 'c1')) : csrfProblem()));
  await restore();
  const e = await send('POST', 'nodes', write('{}')).catch((x: unknown) => x);
  assert.ok(e instanceof ApiError);
  assert.equal(e.status, 403);
  assert.equal(e.message, CSRF_TEXT);
  assert.equal(e.problem?.type, CSRF_PROBLEM);
  assert.deepEqual(f.seen(), ['GET api/v1/auth/me', 'POST api/v1/nodes', 'GET api/v1/auth/me', 'POST api/v1/nodes']);

  // нехватка прав (403 `about:blank`) — без перечитывания входа и повтора
  const g = fake((c) => (isMe(c) ? json(200, me('u1', 'c1')) : problem(403, 'about:blank', 'только администратору')));
  await restore();
  const denied = await send('POST', 'admin/users', write('{}')).catch((x: unknown) => x);
  assert.ok(denied instanceof ApiError && denied.status === 403 && denied.message === 'только администратору');
  assert.deepEqual(g.seen(), ['GET api/v1/auth/me', 'POST api/v1/admin/users']);

  // два запроса с устаревшим токеном разом — одно перечитывание входа на оба
  const gate = deferred();
  let session = me('u1', 'c1');
  const h = fake(async (c) => {
    if (!isMe(c)) return c.headers['X-CSRF-Token'] === session.csrf ? json(201, {}) : csrfProblem();
    if (session.csrf === 'c2') await gate.promise;
    return json(200, session);
  });
  await restore();
  session = me('u1', 'c2');
  const both = Promise.all([send('POST', 'a', write('1')), send('POST', 'b', write('2'))]);
  await settle();
  gate.resolve();
  const [ra, rb] = await both;
  assert.deepEqual([ra.status, rb.status], [201, 201]);
  assert.equal(h.calls.filter(isMe).length, 2, h.seen().join('\n'));
  assert.equal(h.calls.filter((c) => c.method === 'POST').length, 4);
});

test('request_reloads_on_user_change', async () => {
  // вход в другой вкладке другим пользователем: перезагрузка, без повтора и без чужого токена
  let session = me('u1', 'c1');
  const f = fake((c) => (isMe(c) ? json(200, session) : csrfProblem()));
  await restore();
  session = me('u2', 'c9');
  const e = await send('POST', 'nodes', write('{}')).catch((x: unknown) => x);
  assert.equal(f.reloads(), 1);
  assert.ok(e instanceof ApiError && e.status === 403 && e.problem?.type === CSRF_PROBLEM);
  assert.deepEqual(f.seen(), ['GET api/v1/auth/me', 'POST api/v1/nodes', 'GET api/v1/auth/me']);
  assert.equal(csrfToken(), 'c1');

  // тот же id, но администратор вместо пользователя — другой вход
  assert.equal(sameUser(me('u1', 'x'), me('u1', 'y')), true);
  assert.equal(sameUser(me('u1', 'x', 'user'), me('u1', 'x', 'admin')), false);
  assert.equal(sameUser(null, me('u1', 'x')), false);

  // сообщение канала о входе другого пользователя — перечитать вход и перезагрузить
  const g = fake((c) => (isMe(c) ? json(200, session) : json(201, {})));
  session = me('u1', 'c1');
  await restore();
  listen();
  session = me('u2', 'c9');
  const reloaded = g.reloaded();
  g.deliver({ kind: 'login', user: 'u2' });
  await reloaded;
  assert.equal(g.reloads(), 1);
  assert.deepEqual(g.seen(), ['GET api/v1/auth/me', 'GET api/v1/auth/me']);
  // чужие и испорченные сообщения канала — без запросов
  g.deliver({ kind: 'login' });
  g.deliver({ kind: 'drop', user: 'u2' });
  g.deliver('login');
  await settle();
  assert.equal(g.calls.length, 2);
});

test('session_lost_on_401_and_back_on_same_user', async () => {
  // 403 `/problems/csrf`, а перечитывание входа — 401: истечение (`lost`), ошибка 401, без повтора
  const DENIED = () => problem(401, 'about:blank', 'требуется аутентификация');
  let alive = true;
  let writes: 'csrf' | '401' = 'csrf';
  const f = fake((c) => {
    if (isMe(c)) return alive ? json(200, me('u1', 'c1')) : DENIED();
    if (c.url === 'api/v1/auth/login') return DENIED();
    return writes === 'csrf' ? csrfProblem() : DENIED();
  });
  await restore();
  alive = false;
  const e = await send('POST', 'nodes', write('{}')).catch((x: unknown) => x);
  assert.ok(e instanceof ApiError && e.status === 401);
  assert.deepEqual(f.seen(), ['GET api/v1/auth/me', 'POST api/v1/nodes', 'GET api/v1/auth/me']);
  assert.deepEqual(f.events, [{ type: 'lost', reason: 'expired' }]);
  assert.equal(f.reloads(), 0);
  // любой 401 (опрос баннера) — `lost`; 401 входа (неверный пароль) — нет
  writes = '401';
  await send('GET', 'spaces', { headers: {} }).catch(() => {});
  await send('POST', 'auth/login', write('{}')).catch(() => {});
  assert.deepEqual(f.events, [
    { type: 'lost', reason: 'expired' },
    { type: 'lost', reason: 'expired' },
  ]);

  // выход в другой вкладке: перечитать вход, 401 — `lost` с причиной «выход»
  listen();
  f.events.length = 0;
  f.deliver({ kind: 'logout', user: 'u1' });
  await settle();
  assert.deepEqual(f.events, [{ type: 'lost', reason: 'logout' }]);

  // вход тем же пользователем в другой вкладке: новый токен и `back`, без перезагрузки
  let token = 'c1';
  const g = fake((c) => (isMe(c) ? json(200, me('u1', token)) : json(201, {})));
  await restore();
  listen();
  token = 'c5';
  g.deliver({ kind: 'login', user: 'u1' });
  await settle();
  assert.deepEqual(g.events, [{ type: 'back', me: me('u1', 'c5') }]);
  assert.equal(csrfToken(), 'c5');
  assert.equal(g.reloads(), 0);
});

test('restore_keeps_cookie_on_503_and_network', async () => {
  // 503 (служба перезапускается) — исключение, а не «нет сессии»
  const f = fake(() => problem(503, 'about:blank', 'сервер занят'));
  const busy = await restore().catch((x: unknown) => x);
  assert.ok(busy instanceof ApiError && busy.status === 503);
  // сети нет — исключение сети
  const g = fake(() => {
    throw new TypeError('Failed to fetch');
  });
  const down = await restore().catch((x: unknown) => x);
  assert.ok(down instanceof TypeError);
  // экран входа — только на 401
  const h = fake(() => problem(401, 'about:blank', 'требуется аутентификация'));
  assert.equal(await restore(), null);
  // cookie не тронута: только чтение входа, ни выхода, ни входа; сигнала `lost` при старте нет
  for (const x of [f, g, h]) {
    assert.deepEqual(x.seen(), ['GET api/v1/auth/me']);
    assert.deepEqual(x.events, []);
  }
  assert.equal(hasSession(), false);
  // пауза повтора: 1, 2, 4, 8 с, дальше — 15 с
  assert.deepEqual([0, 1, 2, 3, 4, 5, 9].map(bootRetryMs), [1000, 2000, 4000, 8000, 15000, 15000, 15000]);
});

test('channel_message_has_no_secrets', async () => {
  const f = fake((c) => (isMe(c) ? json(200, me('u1', 'c1')) : json(200, { csrf: 'c1' })));
  const m = await signIn('u1', 'пароль');
  assert.deepEqual(m, me('u1', 'c1'));
  assert.equal(csrfToken(), 'c1');
  // вход — без CSRF (его ещё нет), тело — логин и пароль
  assert.equal(f.calls[0].headers['X-CSRF-Token'], undefined);
  assert.deepEqual(JSON.parse(String(f.calls[0].body)), { login: 'u1', password: 'пароль' });
  // канал: ровно вид события и id пользователя — ни токена, ни пароля
  assert.deepEqual(f.posted, [{ kind: 'login', user: 'u1' }]);
  assert.deepEqual(Object.keys(f.posted[0]).sort(), ['kind', 'user']);
  forget();
  assert.deepEqual(f.posted, [
    { kind: 'login', user: 'u1' },
    { kind: 'logout', user: 'u1' },
  ]);
  assert.equal(hasSession(), false);
  assert.equal(f.reloads(), 0);
});
