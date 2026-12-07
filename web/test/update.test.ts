// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Обновление сервера в WebUI (M8.9 §7, §5.4): порядок версий (как `zam_core::version`), пометка
// клиента старее сервера, шаги и итог задачи, режим запуска, строка проверки выпусков, ссылка на
// выпуск, отказ частой и идущей проверки, признак «сервер недоступен», подсказка долгой
// недоступности, одна плашка после неудачного опроса и опрос после прочего отказа (M8.10 §11, D63).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ApiError } from '../src/lib/apiError.ts';
import { byText } from '../src/lib/backupsBy.ts';
import {
  CHECK_RUNNING,
  checkLine,
  clientNote,
  cmpVersion,
  isTerminal,
  jobSteps,
  modeText,
  pollFailed,
  pollNeeded,
  rateText,
  releaseUrl,
  resultText,
  STUCK_MS,
  stateText,
  stuckHint,
  timedOut,
  unreachable,
  UPDATE_REQUEST_MS,
  whenText,
} from '../src/lib/update.ts';

const job = (state: string, over: Record<string, unknown> = {}) =>
  ({
    job: 'j',
    from: '0.0.33-m8.9',
    to: '0.0.34-m9',
    state,
    started_at: '2026-12-10T12:00:00Z',
    updated_at: '2026-12-10T12:31:00Z',
    message: null,
    error: null,
    ...over,
  }) as Parameters<typeof resultText>[0];

test('update_version_order_as_core', () => {
  // случаи `zam_core::version` (порядок сервера и клиента)
  assert.ok(cmpVersion('0.0.33-m8.9', '0.0.32-m8.8.3')! > 0);
  assert.ok(cmpVersion('0.0.33', '0.0.33-m8.9')! > 0);
  assert.ok(cmpVersion('0.0.33-m10', '0.0.33-m9')! > 0);
  assert.ok(cmpVersion('0.0.33-m8.10', '0.0.33-m8.9')! > 0);
  assert.ok(cmpVersion('0.0.33-rc', '0.0.33-beta')! > 0);
  assert.ok(cmpVersion('0.0.33-m8.9.1', '0.0.33-m8.9')! > 0);
  assert.ok(cmpVersion('0.1.0', '0.0.99')! > 0);
  assert.ok(cmpVersion('0.0.10', '0.0.9')! > 0);
  assert.equal(cmpVersion('v0.0.33-m8.9', '0.0.33-m8.9'), 0);
  assert.equal(cmpVersion('0.0.33-m8.9 (abc123)', '0.0.33-m8.9'), 0);
  // числа частей — по значению при любой длине
  assert.ok(cmpVersion('0.0.1-m100000000000000000000', '0.0.1-m99999999999999999999')! > 0);
  // не версия — не сравнивается
  assert.equal(cmpVersion('0.0', '0.0.1'), null);
  assert.equal(cmpVersion('0.0.1+build', '0.0.1'), null);
  assert.equal(cmpVersion('0.0.1-', '0.0.1'), null);
  assert.equal(cmpVersion('0.0.1 tail', '0.0.1'), null);
});

test('update_client_note_older_than_server', () => {
  const c = { machine: 'ws', version: '0.0.32-m8.8.3', platform: 'linux-x64', last_seen: '2026-12-10T12:00:00Z' };
  assert.equal(clientNote(c, '0.0.33-m8.9'), 'обновится при старте сессии');
  assert.equal(clientNote({ ...c, version: '0.0.33-m8.9' }, '0.0.33-m8.9'), null);
  assert.equal(clientNote({ ...c, version: '99.0.0' }, '0.0.33-m8.9'), null);
  // версия сервера из подмены тестов — не версия: без пометки
  assert.equal(clientNote(c, 'тест'), null);
});

test('update_job_steps_and_texts', () => {
  for (const s of ['done', 'rolled_back', 'failed'] as const) assert.equal(isTerminal(s), true);
  for (const s of ['backup', 'requested', 'downloading', 'rolling_back'] as const) assert.equal(isTerminal(s), false);
  const marks = (s: string) => jobSteps(s as never).map((x) => `${x.label}:${x.mark}`).join(' ');
  assert.equal(
    marks('backup'),
    'копия:current загрузка:todo проверка:todo остановка:todo установка:todo запуск:todo готово:todo',
  );
  // запрос записан, помощник ещё не взял — «загрузка» впереди и текущая
  assert.equal(marks('requested'), marks('downloading'));
  assert.equal(
    marks('installing'),
    'копия:done загрузка:done проверка:done остановка:done установка:current запуск:todo готово:todo',
  );
  // откат и итоги — без шагов
  assert.deepEqual(jobSteps('rolling_back'), []);
  assert.deepEqual(jobSteps('done'), []);
  assert.equal(stateText(job('requested')), 'запрос записан — ждём помощника обновления');
  assert.equal(stateText(job('installing')), 'устанавливаются файлы новой версии');
  assert.equal(stateText(job('rolling_back')), 'откат к прежней версии');
  assert.equal(resultText(job('done')), 'готово');
  assert.equal(resultText(job('rolled_back', { error: 'новая версия не ответила' })), 'откат: новая версия не ответила');
  assert.equal(resultText(job('failed', { error: 'копия не снята' })), 'не удалось: копия не снята');
  assert.equal(resultText(job('failed')), 'не удалось: причина не известна');
});

test('update_mode_text', () => {
  assert.equal(modeText({ kind: 'systemd', service: 'zam-server', can_apply: true, reason: null }), 'служба systemd zam-server');
  assert.equal(modeText({ kind: 'windows', service: 'ZeroAIMemory', can_apply: true, reason: null }), 'служба Windows ZeroAIMemory');
  assert.equal(modeText({ kind: 'systemd', service: null, can_apply: false, reason: 'x' }), 'служба systemd');
  assert.equal(modeText({ kind: 'console', service: null, can_apply: false, reason: 'x' }), 'не служба (консоль, NSSM и т. п.)');
});

test('update_check_line', () => {
  const now = Date.parse('2026-12-10T12:00:00Z');
  const tz = 'UTC';
  const on = { enabled: true, checked_at: '2026-12-10T09:03:00Z', next_at: '2026-12-10T15:03:00Z', error: null };
  assert.equal(checkLine(on, now, tz), 'включена · 09:03, следующая 15:03');
  // прошлый день — с датой
  assert.equal(checkLine({ ...on, checked_at: '2026-12-09T21:03:00Z' }, now, tz), 'включена · 09.12.2026, 21:03, следующая 15:03');
  assert.equal(checkLine({ ...on, checked_at: null }, now, tz), 'включена · ещё не проверялись, следующая 15:03');
  assert.equal(checkLine({ ...on, next_at: null }, now, tz), 'включена · 09:03');
  assert.equal(checkLine({ ...on, enabled: false }, now, tz), 'выключена');
  assert.equal(whenText('2026-12-10T00:05:00Z', now, tz), '00:05');
  assert.equal(whenText('2026-12-11T00:05:00Z', now, tz), '11.12.2026, 00:05');
});

test('update_release_url_https_only', () => {
  assert.equal(releaseUrl('https://github.com/x/y/releases/tag/v1.0.0'), 'https://github.com/x/y/releases/tag/v1.0.0');
  assert.equal(releaseUrl('javascript:alert(1)'), null);
  assert.equal(releaseUrl('http://github.com/x'), null);
  assert.equal(releaseUrl(' https://x'), null);
  assert.equal(releaseUrl(''), null);
});

test('update_rate_and_unreachable', () => {
  assert.equal(rateText(42), 'Проверять выпуски можно не чаще раза в минуту: повторите через 42 с.');
  assert.equal(rateText(null), 'Проверять выпуски можно не чаще раза в минуту: повторите через минуту.');
  assert.equal(rateText(0), 'Проверять выпуски можно не чаще раза в минуту: повторите через минуту.');
  // две причины 429 различаются по `code` тела: частая проверка и идущая (фоновая)
  assert.equal(
    rateText(60, 'update_check_recent'),
    'Проверять выпуски можно не чаще раза в минуту: повторите через 60 с.',
  );
  assert.equal(rateText(60, 'update_check_running'), 'Проверка выпусков уже идёт: повторите через минуту.');
  assert.equal(rateText(null, CHECK_RUNNING), 'Проверка выпусков уже идёт: повторите через минуту.');
  // сетевой сбой fetch, 502–504 — сервер недоступен (перезапуск); прочие отказы — нет
  assert.equal(unreachable(new TypeError('Failed to fetch')), true);
  for (const s of [502, 503, 504]) assert.equal(unreachable(new ApiError(s, 'x')), true);
  for (const s of [400, 401, 409, 500]) assert.equal(unreachable(new ApiError(s, 'x')), false);
  assert.equal(unreachable(new Error('x')), false);
  // истёкший срок опроса (AbortController) — тоже недоступность: идёт отсчёт подсказки «зависло»
  assert.equal(unreachable(new DOMException('x', 'TimeoutError')), true);
  assert.equal(unreachable(new DOMException('x', 'AbortError')), true);
  assert.equal(timedOut(new DOMException('x', 'TimeoutError')), true);
  assert.equal(timedOut(new Error('x')), false);
  assert.equal(timedOut(null), false);
  assert.equal(UPDATE_REQUEST_MS, 15_000);
});

test('update_stuck_hint_after_20_min', () => {
  const t0 = Date.parse('2026-12-10T12:00:00Z');
  const systemd = { kind: 'systemd', service: 'zam-mem', can_apply: true, reason: null } as const;
  assert.equal(STUCK_MS, 20 * 60_000);
  // раньше 20 мин — без подсказки
  assert.equal(stuckHint(t0, t0 + STUCK_MS - 1, systemd), null);
  // 20 мин и дольше — минуты, статус задачи, журнал помощника; journalctl — у службы systemd по
  // её имени
  assert.deepEqual(stuckHint(t0, t0 + 25 * 60_000 + 30_000, systemd), {
    minutes: 25,
    status: 'zam-server update status',
    log: '<data_dir>/update/update.log',
    journal: 'journalctl -u zam-mem-update',
  });
  // служба Windows, консоль, режим ещё не известен (первая загрузка) — без journalctl
  for (const mode of [{ kind: 'windows', service: 'zam', can_apply: true, reason: null } as const, null]) {
    assert.equal(stuckHint(t0, t0 + STUCK_MS, mode)?.journal, null);
    assert.equal(stuckHint(t0, t0 + STUCK_MS, mode)?.minutes, 20);
  }
});

test('backup_by_update_label', () => {
  // копия перед обновлением сервера (`by: "update"`, M8.9 §5.3 п. 2)
  assert.equal(byText('update'), 'перед обновлением');
  assert.equal(byText('schedule'), 'по расписанию');
  assert.equal(byText('webui'), 'из WebUI');
  // `by` не пришёл — страница «Копии»; копия из консоли (M8.10 §11 M7) — своей подписью
  assert.equal(byText(undefined), 'из WebUI');
  assert.equal(byText('console'), 'из консоли');
});

test('update_one_plate_after_poll_failure', () => {
  // M8.10 §11, D63: после неудачного опроса на странице — одна плашка: «Сервер перезапускается…»
  // или ошибка, не обе
  const t = Date.parse('2026-12-10T12:00:00Z');
  const since = t - 60_000;
  const net = new TypeError('Failed to fetch');
  // сервер недоступен, а ждать есть чего (идёт задача, вида ещё нет) — ожидание с момента первого
  // сбоя, ошибки нет
  assert.deepEqual(pollFailed(null, net, true, t, 'Нет связи с сервером'), { downSince: t, restarting: t, error: '' });
  assert.deepEqual(pollFailed(since, net, true, t, 'Нет связи с сервером'), {
    downSince: since,
    restarting: since,
    error: '',
  });
  for (const e of [new ApiError(502, 'x'), new ApiError(503, 'x'), new ApiError(504, 'x'), new DOMException('x', 'TimeoutError')]) {
    assert.deepEqual(pollFailed(since, e, true, t, 'x'), { downSince: since, restarting: since, error: '' }, String(e));
  }
  // прочий отказ, пока «перезапускается…», — ошибкой, а ожидание снято; момент первого сбоя —
  // прежний
  assert.deepEqual(pollFailed(since, new ApiError(500, 'сбой'), true, t, 'сбой'), {
    downSince: since,
    restarting: null,
    error: 'сбой',
  });
  assert.deepEqual(pollFailed(since, new ApiError(409, 'нет'), true, t, 'нет'), {
    downSince: since,
    restarting: null,
    error: 'нет',
  });
  // ждать нечего (задача итоговая, вид есть) — и недоступность ошибкой
  assert.deepEqual(pollFailed(null, net, false, t, 'Нет связи с сервером'), {
    downSince: t,
    restarting: null,
    error: 'Нет связи с сервером',
  });
  // ни один исход не даёт двух плашек и не оставляет страницу без плашки
  for (const e of [net, new ApiError(500, 'x'), new ApiError(503, 'x'), new Error('x')]) {
    for (const waiting of [true, false]) {
      for (const prev of [null, since]) {
        const p = pollFailed(prev, e, waiting, t, 'текст');
        assert.ok((p.restarting === null) !== (p.error === ''), `${e} ${waiting} ${prev}`);
        assert.equal(p.downSince, prev ?? t, `${e} ${waiting} ${prev}`);
      }
    }
  }
});

test('update_poll_after_other_failure', () => {
  // ревью T13, Minor 1 (а): страница открыта, сервер недоступен («Сервер недоступен, жду…», вида
  // нет), и пришёл прочий отказ (500, не-JSON прокси) — ошибкой, но опрос не останавливается:
  // страница поднимется сама, когда сервер ответит
  const t = Date.parse('2026-12-10T12:00:00Z');
  const down = pollFailed(null, new TypeError('Failed to fetch'), pollNeeded(null, null), t, 'x');
  assert.equal(down.restarting, t);
  assert.equal(pollNeeded(down.restarting, null), true);
  const other = pollFailed(down.downSince, new ApiError(500, 'сбой'), pollNeeded(down.restarting, null), t + 3_000, 'сбой');
  assert.deepEqual(other, { downSince: t, restarting: null, error: 'сбой' });
  assert.equal(pollNeeded(other.restarting, null), true, 'вида нет — опрос идёт и после прочего отказа');
  // прочий отказ уже при открытии страницы — тоже
  assert.equal(pollNeeded(pollFailed(null, new ApiError(500, 'x'), true, t, 'x').restarting, null), true);
  // вид есть: идёт задача — опрос; итоговая задача или задачи нет — разовая загрузка
  const view = (state: string | null) => ({ job: state === null ? null : job(state) });
  assert.equal(pollNeeded(null, view('installing')), true);
  assert.equal(pollNeeded(null, view('done')), false);
  assert.equal(pollNeeded(null, view(null)), false);
  assert.equal(pollNeeded(t, view('done')), true, 'сервер перезапускается — опрос');
});

test('update_stuck_hint_survives_alternating_failures', () => {
  // ревью T13, Minor 1 (б): обрывы и 500 по очереди — отсчёт подсказки «20 мин» идёт с первого
  // неудачного опроса, смена плашки его не сбрасывает; сбрасывает только ответ сервера
  const t0 = Date.parse('2026-12-10T12:00:00Z');
  const fails = [new TypeError('Failed to fetch'), new ApiError(500, 'сбой')];
  let downSince: number | null = null;
  let restarting: number | null = null;
  // опрос раз в 3 с, 20 мин подряд: последний неудачный — ровно через `STUCK_MS`
  let downAt = t0;
  for (let i = 0; i <= STUCK_MS / 3_000; i++) {
    downAt = t0 + i * 3_000;
    const p = pollFailed(downSince, fails[i % 2], pollNeeded(restarting, null), downAt, 'сбой');
    ({ downSince, restarting } = p);
    assert.equal(pollNeeded(restarting, null), true, 'опрос идёт');
  }
  assert.equal(downSince, t0);
  assert.equal(downAt - t0, STUCK_MS);
  const hint = stuckHint(downSince ?? downAt, downAt, null);
  assert.ok(hint, 'подсказка появилась');
  assert.equal(hint.minutes, 20);
});
