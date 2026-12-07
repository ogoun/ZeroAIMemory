// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Разбор отказа API (M7.2, задача 8, ревью r1 m4): `Retry-After` — секунды и HTTP-дата (RFC 9110
// §10.2.3), тело problem+json (RFC 9457), не-JSON и пустое тело — общий помощник `request` и
// `importArchive` (`web/src/lib/apiError.ts`); сбой связи `fetch` по-русски на всех страницах —
// `errorText` и `messageOf` (M8.10 §11, D62).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  ApiError,
  NO_LINK_TEXT,
  TOO_SLOW_TEXT,
  apiError,
  messageOf,
  netErrorText,
  retryAfterSecs,
  timedOut,
} from '../src/lib/apiError.ts';
import { unreachable } from '../src/lib/update.ts';

const NOW = Date.parse('2026-11-23T12:00:00Z');

test('retry_after_seconds_and_http_date', () => {
  assert.equal(retryAfterSecs('30', NOW), 30);
  assert.equal(retryAfterSecs(' 0 ', NOW), 0);
  // HTTP-дата (IMF-fixdate): секунды до неё, дробная — вверх
  assert.equal(retryAfterSecs('Mon, 23 Nov 2026 12:00:45 GMT', NOW), 45);
  assert.equal(retryAfterSecs(new Date(NOW + 1500).toUTCString(), NOW - 500), 2);
  // прошедшая дата — повторять сразу
  assert.equal(retryAfterSecs('Mon, 23 Nov 2026 11:59:00 GMT', NOW), 0);
  // нет заголовка или не разобрать — null
  assert.equal(retryAfterSecs(null, NOW), null);
  assert.equal(retryAfterSecs('', NOW), null);
  assert.equal(retryAfterSecs('скоро', NOW), null);
  assert.equal(retryAfterSecs('-5', NOW), null);
  assert.equal(retryAfterSecs('12.5', NOW), null);
  // только цифры — секунды, а не год
  assert.equal(retryAfterSecs('2026', NOW), 2026);
  // RFC 850 и asctime (без зоны — GMT) — тоже HTTP-даты
  assert.equal(retryAfterSecs('Monday, 23-Nov-26 12:00:10 GMT', NOW), 10);
  assert.equal(retryAfterSecs('Mon Nov 23 12:00:20 2026', NOW), 20);
});

test('api_error_problem_json', () => {
  const body = JSON.stringify({ type: '/problems/busy', title: 'Service Unavailable', status: 503, detail: 'занято' });
  const e = apiError(503, 'Service Unavailable', body, '30', NOW);
  assert.ok(e instanceof ApiError);
  assert.ok(e instanceof Error);
  assert.equal(e.status, 503);
  assert.equal(e.message, 'занято');
  assert.equal(e.problem?.type, '/problems/busy');
  assert.equal(e.retryAfter, 30);
  // HTTP-дата — тем же разбором
  assert.equal(apiError(503, '', body, 'Mon, 23 Nov 2026 12:01:00 GMT', NOW).retryAfter, 60);
});

test('api_error_without_detail_or_json', () => {
  // problem без detail — текст статуса, тело сохраняется
  const p = apiError(403, 'Forbidden', JSON.stringify({ title: 'Forbidden', status: 403 }), null, NOW);
  assert.equal(p.message, 'Forbidden');
  assert.deepEqual(p.problem, { title: 'Forbidden', status: 403 });
  assert.equal(p.retryAfter, null);
  // detail не строка — текст статуса
  assert.equal(apiError(422, 'Unprocessable', JSON.stringify({ detail: 42 }), null, NOW).message, 'Unprocessable');
  // не JSON (страница прокси), пустое тело, JSON не объект — без problem
  for (const body of ['<html>502 Bad Gateway</html>', '', 'null', '"текст"', '17']) {
    const e = apiError(502, 'Bad Gateway', body, null, NOW);
    assert.equal(e.message, 'Bad Gateway', body);
    assert.equal(e.problem, null, body);
  }
});

test('net_error_text_russian', () => {
  // M8.10 §11, D62: ответа нет — `TypeError` у `fetch` (Chrome — «Failed to fetch», Safari — «Load
  // failed»): по-русски, а не словами браузера
  assert.equal(netErrorText(new TypeError('Failed to fetch')), 'Нет связи с сервером');
  assert.equal(netErrorText(new TypeError('Load failed')), NO_LINK_TEXT);
  // запрос прерван сроком (`AbortController`): причина `TimeoutError` или прерывание без причины
  assert.equal(netErrorText(new DOMException('опрос не ответил вовремя', 'TimeoutError')), 'Сервер не ответил вовремя');
  assert.equal(netErrorText(new DOMException('signal is aborted without reason', 'AbortError')), TOO_SLOW_TEXT);
  // прочее — не сбой связи: разбор — у `errorText` (problem+json, текст ошибки)
  assert.equal(netErrorText(new ApiError(503, 'занято')), null);
  assert.equal(netErrorText(new ApiError(0, 'x')), null);
  assert.equal(netErrorText(new Error('Failed to fetch')), null);
  assert.equal(netErrorText(new DOMException('x', 'NotFoundError')), null);
  assert.equal(netErrorText(null), null);
  assert.equal(netErrorText('Failed to fetch'), null);
});

test('message_of_net_error_russian', () => {
  // M8.10 §11, D62 «все страницы»: места, где отказ показывают его `message` (поиск оболочки,
  // вход, дерево, история, пользователи, «Индекс», окна форм…), сбой связи — тоже по-русски
  assert.equal(messageOf(new TypeError('Failed to fetch')), NO_LINK_TEXT);
  assert.equal(messageOf(new TypeError('NetworkError when attempting to fetch resource.'), 'Ошибка входа'), NO_LINK_TEXT);
  assert.equal(messageOf(new DOMException('x', 'TimeoutError')), TOO_SLOW_TEXT);
  // тексты `ApiError` и прочих ошибок — прежние (не разбор `errorText`: 403 — без «Недостаточно
  // прав»)
  assert.equal(messageOf(new ApiError(403, 'нет права')), 'нет права');
  assert.equal(messageOf(new ApiError(401, 'неверный логин или пароль'), 'Ошибка входа'), 'неверный логин или пароль');
  assert.equal(messageOf(new Error('сбой')), 'сбой');
  // не `Error` — запасной текст
  assert.equal(messageOf('x'), 'Ошибка');
  assert.equal(messageOf(null, 'Ошибка входа'), 'Ошибка входа');
});

test('timed_out_one_rule', () => {
  // признак «прерван сроком» один: текст ошибки (`netErrorText`) и недоступность сервера на
  // «Обновлении» (`unreachable`) не расходятся (ревью T13, Minor 2)
  const cases: unknown[] = [
    new DOMException('x', 'TimeoutError'),
    new DOMException('x', 'AbortError'),
    { name: 'AbortError' },
    new DOMException('x', 'NotFoundError'),
    new Error('x'),
    new ApiError(504, 'x'),
    null,
    'AbortError',
  ];
  for (const e of cases) {
    assert.equal(netErrorText(e) === TOO_SLOW_TEXT, timedOut(e), String(e));
    if (!(e instanceof ApiError)) assert.equal(unreachable(e), timedOut(e), String(e));
  }
});
