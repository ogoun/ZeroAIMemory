// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Сессия WebUI (M8.10 §17.6б, `web/src/lib/session.ts`) с поддельными `fetch`, перезагрузкой и
// каналом вкладок: повтор записи после 403 `/problems/csrf` (п. 3) — у `send` и у отправок мимо
// него (`withCsrfRetry`), перезагрузка при входе другого пользователя (п. 3–5), сигнал `lost` на
// 401 (п. 5) и забытый вход после выхода в другой вкладке (п. 4), повтор запроса, ушедшего до
// нового входа (только того же пользователя: запрос прежнего входа другого — тихая отмена),
// сверка CSRF перед долгой отправкой (`refreshCsrf`), восстановление входа при старте — экран
// входа только на 401 (п. 6), сообщения канала без секретов (п. 4).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ApiError } from '../src/lib/apiError.ts';
import {
  CSRF_PROBLEM,
  bootRetryMs,
  bootRetryable,
  csrfToken,
  forget,
  hasSession,
  refreshCsrf,
  listen,
  onSessionChange,
  restore,
  retryOnCsrf,
  sameUser,
  send,
  setSessionEnv,
  signIn,
  withCsrfRetry,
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

  // выход в другой вкладке: перечитать вход, 401 — `lost` с причиной «выход», вход забыт (экран
  // входа, как при явном выходе)
  listen();
  f.events.length = 0;
  f.deliver({ kind: 'logout', user: 'u1' });
  await settle();
  assert.deepEqual(f.events, [{ type: 'lost', reason: 'logout' }]);
  assert.equal(csrfToken(), '');
  assert.equal(hasSession(), false);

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
  // повторять: сеть, 5xx, временные 408 и 429; прочий 4xx — экран входа
  assert.equal(bootRetryable(new TypeError('Failed to fetch')), true);
  for (const st of [500, 502, 503, 408, 429]) assert.equal(bootRetryable(new ApiError(st, '')), true, String(st));
  for (const st of [400, 403, 404]) assert.equal(bootRetryable(new ApiError(st, '')), false, String(st));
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

test('stale_401_after_relogin_is_retried', async () => {
  // запрос ушёл со старой cookie до входа в этой вкладке; его 401 пришёл после входа — повтор с
  // новой cookie, без `lost` (окно входа снова не открывается)
  const gate = deferred();
  let token = 'c1';
  let spaces = 0;
  const f = fake(async (c) => {
    if (isMe(c)) return json(200, me('u1', token));
    if (c.url === 'api/v1/auth/login') return json(200, { csrf: token });
    spaces++;
    if (spaces === 1) {
      await gate.promise;
      return problem(401, 'about:blank', 'требуется аутентификация');
    }
    return json(200, { items: [] });
  });
  await restore();
  const slow = send('GET', 'spaces', { headers: {} });
  token = 'c2';
  await signIn('u1', 'пароль');
  gate.resolve();
  assert.equal((await slow).status, 200);
  assert.equal(spaces, 2);
  assert.deepEqual(f.events, []);
  assert.equal(csrfToken(), 'c2');
  // без нового входа 401 — `lost`, без повтора
  const g = fake((c) => (isMe(c) ? json(200, me('u1', 'c1')) : problem(401, 'about:blank', 'требуется аутентификация')));
  await restore();
  await send('GET', 'spaces', { headers: {} }).catch(() => {});
  assert.deepEqual(g.seen(), ['GET api/v1/auth/me', 'GET api/v1/spaces']);
  assert.deepEqual(g.events, [{ type: 'lost', reason: 'expired' }]);
});

test('sign_in_other_user_reloads_without_taking_token', async () => {
  // окно входа поверх оболочки пользователя u1, вошёл u2: перезагрузка, токен u2 вкладка не
  // принимает, вход не завершается (окно остаётся до перезагрузки); остальным вкладкам — сообщение
  let session = me('u1', 'c1');
  const f = fake((c) => (isMe(c) ? json(200, session) : json(200, { csrf: session.csrf })));
  await restore();
  session = me('u2', 'c9');
  const reloaded = f.reloaded();
  let settled = false;
  void signIn('u2', 'пароль').then(
    () => (settled = true),
    () => (settled = true),
  );
  await reloaded;
  await settle();
  assert.equal(settled, false);
  assert.equal(csrfToken(), 'c1');
  assert.deepEqual(f.posted, [{ kind: 'login', user: 'u2' }]);
  assert.equal(f.reloads(), 1);
});

test('xhr_send_retries_once_on_csrf_problem', async () => {
  const csrfErr = () => new ApiError(403, CSRF_TEXT, { type: CSRF_PROBLEM, status: 403, detail: CSRF_TEXT });
  // решение «повторять ли»: только 403 `/problems/csrf` и только после первой попытки
  assert.equal(retryOnCsrf(csrfErr(), 0), true);
  assert.equal(retryOnCsrf(csrfErr(), 1), false);
  assert.equal(retryOnCsrf(new ApiError(403, 'нет прав', { type: 'about:blank' }), 0), false);
  assert.equal(retryOnCsrf(new ApiError(401, 'требуется аутентификация'), 0), false);
  assert.equal(retryOnCsrf(new TypeError('Failed to fetch'), 0), false);

  // отправка мимо `send` (XHR): отказ CSRF — `auth/me`, новый токен, ровно одна повторная отправка
  let session = me('u1', 'c1');
  const f = fake(() => json(200, session));
  await restore();
  session = me('u1', 'c2');
  const tokens: string[] = [];
  const ok = await withCsrfRetry(async () => {
    tokens.push(csrfToken());
    if (csrfToken() === 'c1') throw csrfErr();
    return 'принято';
  });
  assert.equal(ok, 'принято');
  assert.deepEqual(tokens, ['c1', 'c2']);
  assert.deepEqual(f.seen(), ['GET api/v1/auth/me', 'GET api/v1/auth/me']);
  // повторный отказ — ошибка с текстом сервера, третьей отправки нет
  let runs = 0;
  const again = await withCsrfRetry(async () => {
    runs++;
    throw csrfErr();
  }).catch((x: unknown) => x);
  assert.ok(again instanceof ApiError && again.message === CSRF_TEXT);
  assert.equal(runs, 2);
  // прочий отказ — без перечитывания входа и повтора
  const calls = f.calls.length;
  runs = 0;
  const denied = await withCsrfRetry(async () => {
    runs++;
    throw new ApiError(403, 'нет прав', { type: 'about:blank' });
  }).catch((x: unknown) => x);
  assert.ok(denied instanceof ApiError && denied.message === 'нет прав');
  assert.equal(runs, 1);
  assert.equal(f.calls.length, calls);
  // вошёл другой пользователь — перезагрузка, без повтора и без его токена
  session = me('u2', 'c9');
  runs = 0;
  const other = await withCsrfRetry(async () => {
    runs++;
    throw csrfErr();
  }).catch((x: unknown) => x);
  assert.ok(other instanceof ApiError && other.problem?.type === CSRF_PROBLEM);
  assert.equal(runs, 1);
  assert.equal(f.reloads(), 1);
  assert.equal(csrfToken(), 'c2');
});

/** Отмена запроса прежнего входа (`abandoned`): `AbortError`, не `ApiError`. */
const isAbandoned = (e: unknown) => e instanceof DOMException && e.name === 'AbortError' && !(e instanceof ApiError);

test('stale_401_after_other_user_login_is_abandoned', async () => {
  // M8.10, рецензия D Important 1: запросы u1 (чтение и запись) ушли до выхода, их 401 и 403
  // `/problems/csrf` пришли после входа u2 в этой вкладке — без повтора (он ушёл бы с cookie и CSRF
  // u2), без перечитывания входа, без события `lost` и без перезагрузки; вкладка остаётся у u2
  const gate = deferred();
  let session = me('u1', 'c1');
  const f = fake(async (c) => {
    if (isMe(c)) return json(200, session);
    if (c.url === 'api/v1/auth/login') return json(200, { csrf: session.csrf });
    await gate.promise;
    return c.method === 'GET' ? problem(401, 'about:blank', 'требуется аутентификация') : csrfProblem();
  });
  await restore();
  const read = send('GET', 'spaces', { headers: {} }).catch((x: unknown) => x);
  const put = send('POST', 'auth/tokens', write('{}')).catch((x: unknown) => x);
  forget();
  session = me('u2', 'c2');
  assert.deepEqual(await signIn('u2', 'пароль'), me('u2', 'c2'));
  const before = f.calls.length;
  gate.resolve();
  assert.ok(isAbandoned(await read), String(await read));
  assert.ok(isAbandoned(await put), String(await put));
  assert.equal(f.calls.length, before, 'ни повтора, ни auth/me');
  assert.deepEqual(f.events, []);
  assert.equal(f.reloads(), 0);
  assert.equal(csrfToken(), 'c2');
  // отправка мимо `send` (XHR), начатая u1 и отвергнутая CSRF после входа u2, — тоже отмена
  let runs = 0;
  const xhr = withCsrfRetry(async () => {
    runs++;
    if (runs === 1) {
      forget();
      session = me('u3', 'c3');
      await signIn('u3', 'пароль');
    }
    throw new ApiError(403, CSRF_TEXT, { type: CSRF_PROBLEM, status: 403, detail: CSRF_TEXT });
  }).catch((x: unknown) => x);
  assert.ok(isAbandoned(await xhr));
  assert.equal(runs, 1);
  assert.equal(f.reloads(), 0);
  assert.equal(csrfToken(), 'c3');
});

test('refresh_csrf_three_outcomes', async () => {
  // M8.10, рецензия D Minor 1: сверка перед архивом и пакетом анализа — один `GET auth/me`
  let session = me('u1', 'c1');
  let lost = false;
  const f = fake((c) => (lost ? problem(401, 'about:blank', 'требуется аутентификация') : json(200, session)));
  await restore();
  // тот же пользователь, вход в другой вкладке сменил токен — вкладка берёт новый
  session = me('u1', 'c2');
  await refreshCsrf();
  assert.equal(csrfToken(), 'c2');
  assert.deepEqual(f.seen(), ['GET api/v1/auth/me', 'GET api/v1/auth/me']);
  assert.equal(f.reloads(), 0);
  assert.deepEqual(f.events, []);
  // другой пользователь — перезагрузка и отмена отправки; его токен вкладка не берёт
  session = me('u2', 'c9');
  const other = await refreshCsrf().catch((x: unknown) => x);
  assert.ok(isAbandoned(other), String(other));
  assert.equal(f.reloads(), 1);
  assert.equal(csrfToken(), 'c2');
  // сессии нет — событие `lost` и 401
  lost = true;
  const gone = await refreshCsrf().catch((x: unknown) => x);
  assert.ok(gone instanceof ApiError && gone.status === 401);
  assert.deepEqual(f.events, [{ type: 'lost', reason: 'expired' }]);
  assert.equal(f.calls.length, 4);
});
