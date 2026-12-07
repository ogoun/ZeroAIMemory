// Сессия WebUI (M8.10 §17.6б): CSRF-токен вкладки, одна точка запроса к API с повтором после
// смены входа в другой вкладке (п. 3), согласование вкладок через `BroadcastChannel` (п. 4),
// сигнал «сессия кончилась» для входа поверх оболочки (п. 5) и восстановление входа при старте
// (п. 6). Cookie сессии (`zam_session`, `HttpOnly`) одна на браузер, а CSRF-токен каждая вкладка
// держит в памяти этого модуля: после входа в другой вкладке он устаревает, и запись получает 403
// `/problems/csrf` — тогда модуль перечитывает `auth/me` и повторяет запрос один раз.
// Модуль без runtime-импортов, кроме `apiError.ts`: его читает `node --test`
// (`web/test/session.test.ts`) с поддельными `fetch`, перезагрузкой и каналом (`setSessionEnv`).
import { ApiError, apiError } from './apiError.ts';

/** Ответ `GET auth/me`: кто вошёл и CSRF-токен этой сессии. */
export interface Me {
  /** `admin` — администратор из конфигурации, `user` — пользователь (§11.4). */
  kind: 'admin' | 'user';
  /** Чем входили: логин администратора или имя пользователя. */
  login: string;
  /** Имя пользователя базы. */
  name: string;
  user_id: string;
  /** Пароль задал администратор: до смены доступна только смена пароля. */
  must_change_password: boolean;
  csrf: string;
}

/** Тип problem отказа CSRF сервера (`error.rs`, `CSRF_PROBLEM`). */
export const CSRF_PROBLEM = '/problems/csrf';
/** Имя канала вкладок (§17.6б п. 4). */
export const SESSION_CHANNEL = 'zam-session';
/** Надпись над входом поверх оболочки: сессия кончилась (§17.6б, поправка 2026-12-06). */
export const EXPIRED_TEXT =
  'Сессия истекла (вход действует 7 суток без работы) — войдите снова, набранное сохранится';
/** Надпись экрана входа после выхода в другой вкладке (§17.6б п. 4: экран входа, оболочки с
 * данными нет — как при явном выходе). */
export const LOGGED_OUT_TEXT = 'Вход закрыт в другой вкладке — войдите снова';
/** Старт: сервер не ответил, ответил 5xx или временным отказом — повтор, cookie не трогается
 * (§17.6б п. 6). */
export const UNREACHABLE_TEXT = 'Сервер недоступен — повтор…';

/** Сообщение канала вкладок: вид события и id пользователя — без секретов (CSRF, cookie). */
export interface SessionMessage {
  kind: 'login' | 'logout';
  user: string;
}

/** Канал вкладок: отправка и приём (обёртка `BroadcastChannel`; свои сообщения не приходят). */
export interface SessionChannel {
  post(m: SessionMessage): void;
  listen(cb: (data: unknown) => void): void;
}

/** Событие сессии для оболочки (`App.svelte`): `lost` — сессии нет (`expired` — 401: вход поверх
 * оболочки; `logout` — выход в другой вкладке: экран входа, вкладка уже забыла вход), `back` —
 * вход в другой вкладке тем же пользователем или из экрана входа (новый CSRF уже принят). Вход
 * другого пользователя событием не приходит: модуль перезагружает страницу сам. */
export type SessionEvent = { type: 'lost'; reason: 'expired' | 'logout' } | { type: 'back'; me: Me };

/** Окружение модуля: браузер или поддельное в тестах. */
export interface SessionEnv {
  fetch: (input: string, init: RequestInit) => Promise<Response>;
  reload: () => void;
  channel: () => SessionChannel | null;
}

function browserChannel(): SessionChannel | null {
  // без `BroadcastChannel` хватает повтора по 403 `/problems/csrf` (§17.6б п. 4)
  if (typeof BroadcastChannel === 'undefined') return null;
  const bc = new BroadcastChannel(SESSION_CHANNEL);
  return {
    post: (m) => bc.postMessage(m),
    listen: (cb) => bc.addEventListener('message', (e) => cb(e.data)),
  };
}

const browserEnv = (): SessionEnv => ({
  fetch: (input, init) => fetch(input, init),
  reload: () => location.reload(),
  channel: browserChannel,
});

let env: SessionEnv = browserEnv();
/** CSRF-токен вкладки — только в памяти (приходит в ответе на вход и в `auth/me`). */
let csrf = '';
/** Кто вошёл в этой вкладке; после истечения сессии остаётся — с ним сверяется новый вход. */
let who: Pick<Me, 'kind' | 'user_id'> | null = null;
/** Поколение входа вкладки: растёт при каждом принятии токена (`adopt`). Ответ 401 на запрос,
 * ушедший до нового входа (старой cookie), — не конец новой сессии (`send` повторяет запрос). */
let epoch = 0;
/** Канал вкладок: `undefined` — ещё не открыт, `null` — нет в браузере. */
let chan: SessionChannel | null | undefined;
let listening = false;
/** Идущее перечитывание `auth/me`: одно на все запросы, получившие 403 `/problems/csrf` разом. */
let pending: Promise<Recheck> | null = null;
const subscribers = new Set<(e: SessionEvent) => void>();

/** Подменяет окружение и сбрасывает состояние модуля (тесты, `web/test/session.test.ts`). */
export function setSessionEnv(e: Partial<SessionEnv>): void {
  env = { ...browserEnv(), ...e };
  csrf = '';
  who = null;
  epoch = 0;
  chan = undefined;
  listening = false;
  pending = null;
  subscribers.clear();
}

/** CSRF-токен вкладки — для `XMLHttpRequest` с ходом отправки (`api.ts`). */
export const csrfToken = (): string => csrf;
export const hasSession = (): boolean => csrf !== '';

/** Тот же вход: вид (`admin`/`user`) и id пользователя. */
export const sameUser = (a: Pick<Me, 'kind' | 'user_id'> | null, b: Pick<Me, 'kind' | 'user_id'> | null): boolean =>
  a !== null && b !== null && a.kind === b.kind && a.user_id === b.user_id;

/** Вкладка с начала запроса не сменила пользователя (оба без входа — тоже тот же). */
const sameTab = (a: Pick<Me, 'kind' | 'user_id'> | null, b: Pick<Me, 'kind' | 'user_id'> | null): boolean =>
  (a === null && b === null) || sameUser(a, b);

/** Отмена запроса прежнего входа вкладки (начат до выхода, ответ пришёл после входа другого
 * пользователя): не 401 и не 403 — оболочка, начавшая запрос, уже снята, а 401 открыл бы «Сессия
 * истекла» над оболочкой нового входа; отмену (`AbortError`) окна и страницы глотают молча
 * (M8.10, рецензия D Important 1). */
export const abandoned = (): DOMException => new DOMException('запрос прежнего входа отменён', 'AbortError');

/** Пауза перед `attempt`-й (с 0) повторной попыткой восстановить вход при старте: 1, 2, 4… с,
 * не больше 15 с (§17.6б п. 6). */
export const bootRetryMs = (attempt: number): number => Math.min(1000 * 2 ** Math.max(0, attempt), 15_000);

/** Отказ восстановления входа при старте — повторять (§17.6б п. 6): сеть и прочие исключения без
 * ответа, 5xx, временные 408 и 429. Прочий ответ 4xx (401 сюда не доходит) — экран входа. */
export const bootRetryable = (e: unknown): boolean =>
  !(e instanceof ApiError) || e.status >= 500 || e.status === 408 || e.status === 429;

/** Подписка оболочки на события сессии; возвращает отписку. */
export function onSessionChange(cb: (e: SessionEvent) => void): () => void {
  subscribers.add(cb);
  return () => subscribers.delete(cb);
}

function emit(e: SessionEvent): void {
  for (const cb of subscribers) cb(e);
}

function adopt(m: Me): void {
  csrf = m.csrf;
  who = { kind: m.kind, user_id: m.user_id };
  epoch++;
}

/** Забыть вход вкладки (выход здесь или в другой вкладке). */
function drop(): void {
  csrf = '';
  who = null;
}

function channel(): SessionChannel | null {
  if (chan === undefined) chan = env.channel();
  return chan;
}

/** Сообщить остальным вкладкам о входе или выходе пользователя `user`. */
function announce(kind: SessionMessage['kind'], user: string): void {
  try {
    channel()?.post({ kind, user });
  } catch {
    /* канал закрыт — остальные вкладки догонят по 403 `/problems/csrf` */
  }
}

/** Отказ ответа `r` → `ApiError` (тот же разбор, что у всех запросов). */
async function failure(r: Response): Promise<ApiError> {
  let text = '';
  try {
    text = await r.text();
  } catch {
    /* тело оборвано */
  }
  return apiError(r.status, r.statusText, text, r.headers.get('Retry-After'));
}

/** Итог перечитывания входа: сессия жива (`me`) или кончилась (`lost` — отказ 401). */
type Recheck = { me: Me } | { lost: ApiError };

/** `GET auth/me` мимо `send` (без сигнала `lost`): 401 — `lost`, сеть и прочие отказы — исключение.
 * Одновременные вызовы делят один запрос. */
function recheck(): Promise<Recheck> {
  pending ??= (async (): Promise<Recheck> => {
    const r = await env.fetch('api/v1/auth/me', { method: 'GET', credentials: 'same-origin' });
    if (r.status === 401) return { lost: await failure(r) };
    if (!r.ok) throw await failure(r);
    return { me: (await r.json()) as Me };
  })().finally(() => (pending = null));
  return pending;
}

/** Свежее перечитывание входа: дождаться идущего (оно могло уйти до смены cookie) и начать
 * новое. */
async function freshCheck(): Promise<Recheck> {
  if (pending) await pending.catch(() => {});
  return recheck();
}

/** Запрос `send`: заголовки и тело уже готовы, CSRF ставит модуль. */
export interface SendInit {
  headers: Record<string, string>;
  body?: BodyInit;
  signal?: AbortSignal;
}

/** Отказ 403 `/problems/csrf`: вход в браузере сменился, сервер запрос не выполнил. */
export const isCsrfProblem = (e: unknown): e is ApiError =>
  e instanceof ApiError && e.status === 403 && e.problem?.type === CSRF_PROBLEM;

/** Повторять ли отправку после отказа `e` на попытке `attempt` (с 0): только 403
 * `/problems/csrf` и только один раз (§17.6б п. 3). */
export const retryOnCsrf = (e: unknown, attempt: number): boolean => attempt === 0 && isCsrfProblem(e);

/** Сверить вход вкладки `prev` с сервером (`GET auth/me`, одно на все вызовы разом): тот же
 * пользователь — его CSRF (поколение входа растёт, только если токен сменился); другой —
 * перезагрузка страницы и исключение `other()` (токен чужого входа не принимается); 401 — событие
 * `lost` и исключение 401; сеть — исключение сети. */
async function reconcile(prev: Pick<Me, 'kind' | 'user_id'> | null, other: () => Error): Promise<void> {
  const check = await recheck();
  if ('lost' in check) {
    emit({ type: 'lost', reason: 'expired' });
    throw check.lost;
  }
  if (!sameUser(prev, check.me)) {
    env.reload();
    throw other();
  }
  if (check.me.csrf !== csrf || !sameUser(who, check.me)) adopt(check.me);
}

/**
 * Восстановить CSRF вкладки после отказа `err` 403 `/problems/csrf` (§17.6б п. 3) — общий шаг
 * `send` и отправок мимо него (`XMLHttpRequest` с ходом загрузки, `withCsrfRetry`) для запроса,
 * начатого входом `prev` (по умолчанию — нынешним): `GET auth/me` (одно на все отказы разом); тот
 * же пользователь — новый токен; другой — перезагрузка страницы и исключение `err`; 401 — событие
 * `lost` и исключение 401; сеть — исключение сети.
 */
export function recoverCsrf(err: ApiError, prev: Pick<Me, 'kind' | 'user_id'> | null = who): Promise<void> {
  return reconcile(prev, () => err);
}

/**
 * Сверить CSRF вкладки перед долгой отправкой мимо `send` (архив импорта, пакет анализа
 * документов): у тела больше 16 МиБ или дольше 5 с сервер рвёт соединение, не ответив 403
 * `/problems/csrf`, — устаревший токен (вход в другой вкладке, сообщение канала не дошло) повтор
 * `withCsrfRetry` не заметил бы (M8.10, рецензия D Minor 1). `GET auth/me`: тот же пользователь —
 * его CSRF; другой — перезагрузка страницы и отмена (`AbortError`, отправки нет); 401 — событие
 * `lost` и исключение 401; сеть — исключение сети.
 */
export function refreshCsrf(): Promise<void> {
  return reconcile(who, abandoned);
}

/** Отправка мимо `send` (`run` — одна попытка, заголовки CSRF — заново при каждом вызове) с тем же
 * правилом: 403 `/problems/csrf` — `recoverCsrf` от имени начавшего отправку и ровно одна
 * повторная отправка; вкладка за время отправки сменила пользователя — отмена (`abandoned`). */
export async function withCsrfRetry<T>(run: () => Promise<T>): Promise<T> {
  const startedWho = who;
  try {
    return await run();
  } catch (e) {
    if (!retryOnCsrf(e, 0)) throw e;
    if (!sameTab(startedWho, who)) throw abandoned();
    await recoverCsrf(e as ApiError, startedWho);
    return run();
  }
}

/** Пути, чей 401 — не конец сессии: вход (неверный пароль) и выход (сессии уже нет — оболочка
 * и так уходит на экран входа). */
const NOT_LOST = new Set(['auth/login', 'auth/logout']);

/**
 * Запрос к API `api/v1/{path}`: CSRF-токен вкладки на изменяющих методах, отказ — `ApiError`.
 * 403 `/problems/csrf` (вход в браузере сменился, сервер запрос не выполнил) — `recoverCsrf`
 * (§17.6б п. 3): тот же пользователь — новый токен и один повтор запроса (повторный отказ —
 * ошибка с текстом сервера); другой пользователь — перезагрузка страницы (вкладка не пишет от
 * чужого имени при своей шапке); 401 — как истечение сессии. Любой 401, кроме `NOT_LOST`, —
 * событие `lost` (вход поверх оболочки, поправка 2026-12-06 к п. 5); 401 запроса, ушедшего до
 * нового входа этой вкладки, сначала повторяется с новой cookie — только если вошёл тот же
 * пользователь. Запрос, начатый до выхода, а отвергнутый (401, 403 `/problems/csrf`) после входа
 * другого пользователя, не повторяется и не будит окно входа: отмена `abandoned` (повтор ушёл бы
 * с cookie и CSRF нового входа — запись от чужого имени, M8.10, рецензия D Important 1).
 */
export async function send(method: string, path: string, init: SendInit): Promise<Response> {
  const attempt = () =>
    env.fetch(`api/v1/${path}`, {
      method,
      headers: method !== 'GET' && csrf ? { ...init.headers, 'X-CSRF-Token': csrf } : init.headers,
      credentials: 'same-origin',
      body: init.body,
      signal: init.signal,
    });
  const started = epoch;
  const startedWho = who;
  let r = await attempt();
  if (r.ok) return r;
  let err = await failure(r);
  // 401 запроса, ушедшего до нового входа в этой вкладке (со старой cookie), — не конец новой
  // сессии: один повтор с ней (401 отдаёт проверка входа до обработчика — запрос ничего не сделал)
  if (err.status === 401 && epoch !== started && !NOT_LOST.has(path)) {
    if (!sameTab(startedWho, who)) throw abandoned();
    r = await attempt();
    if (r.ok) return r;
    err = await failure(r);
  }
  if (method !== 'GET' && retryOnCsrf(err, 0)) {
    if (!sameTab(startedWho, who)) throw abandoned();
    await recoverCsrf(err, startedWho);
    r = await attempt();
    if (r.ok) return r;
    throw lostOn(path, await failure(r));
  }
  throw lostOn(path, err);
}

/** 401 запроса `path` — событие `lost` (кроме `NOT_LOST`); ошибка — как есть. */
function lostOn(path: string, e: ApiError): ApiError {
  if (e.status === 401 && !NOT_LOST.has(path)) emit({ type: 'lost', reason: 'expired' });
  return e;
}

/** Восстанавливает вход по cookie при старте (после F5): `null` — только на 401 (нужен экран
 * входа); сеть и 5xx — исключение, оболочка повторяет попытку и cookie не трогает (§17.6б п. 6). */
export async function restore(): Promise<Me | null> {
  const r = await recheck();
  if ('lost' in r) return null;
  adopt(r.me);
  return r.me;
}

/** Текущий вход (`GET auth/me`) с принятием его CSRF-токена; 401 — `ApiError` и событие `lost`. */
export async function current(): Promise<Me> {
  const r = await recheck();
  if ('lost' in r) {
    emit({ type: 'lost', reason: 'expired' });
    throw r.lost;
  }
  adopt(r.me);
  return r.me;
}

/** Вход (`POST auth/login`, затем `GET auth/me`): остальным вкладкам — `{kind: 'login', user}`.
 * Тот же пользователь, что до истечения сессии в этой вкладке (или вкладка была без входа), —
 * CSRF и кто вошёл — в память вкладки. Другой — перезагрузка, а токен его входа вкладка не
 * принимает: шапка и открытые окна — от прежнего (§17.6б п. 5); промис не завершается, окно
 * входа остаётся до перезагрузки. */
export async function signIn(login: string, password: string): Promise<Me> {
  await send('POST', 'auth/login', {
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ login, password }),
  });
  const prev = who;
  const r = await freshCheck();
  if ('lost' in r) throw r.lost;
  announce('login', r.me.user_id);
  if (prev !== null && !sameUser(prev, r.me)) {
    env.reload();
    return new Promise<Me>(() => {});
  }
  adopt(r.me);
  return r.me;
}

/** Выход: вкладка забывает CSRF и пользователя, остальным — `{kind: 'logout', user}`. */
export function forget(): void {
  const user = who?.user_id;
  drop();
  if (user) announce('logout', user);
}

const isMessage = (d: unknown): d is SessionMessage =>
  typeof d === 'object' &&
  d !== null &&
  ((d as SessionMessage).kind === 'login' || (d as SessionMessage).kind === 'logout') &&
  typeof (d as SessionMessage).user === 'string';

/** Вход или выход в другой вкладке: перечитать `auth/me` (§17.6б п. 4). Тот же пользователь —
 * новый CSRF и `back`; другой — перезагрузка; 401 — `lost`: после выхода в другой вкладке вкладка
 * забывает вход (экран входа, как при явном выходе), иначе — как истечение. Сеть — ничего не
 * менять: следующий запрос разберётся сам. */
async function sync(m: SessionMessage): Promise<void> {
  let r: Recheck;
  try {
    r = await freshCheck();
  } catch {
    return;
  }
  if ('lost' in r) {
    if (who === null) return;
    if (m.kind === 'logout') {
      drop();
      emit({ type: 'lost', reason: 'logout' });
    } else emit({ type: 'lost', reason: 'expired' });
    return;
  }
  if (who !== null && !sameUser(who, r.me)) {
    env.reload();
    return;
  }
  adopt(r.me);
  emit({ type: 'back', me: r.me });
}

/** Слушать канал вкладок (один раз на вкладку; без `BroadcastChannel` — ничего). */
export function listen(): void {
  if (listening) return;
  const c = channel();
  if (!c) return;
  listening = true;
  c.listen((d) => {
    if (isMessage(d)) void sync(d);
  });
}
