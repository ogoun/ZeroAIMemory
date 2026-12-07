// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Локальный препроцессинг запроса (M8.4 §2, §11): разбор поля `preprocess` настроек, секунды
// бюджета ↔ мс API, проверка полей и отказ сервера по полю, состояние `effective` словами, строки
// `kind: "preprocess"` журнала вызовов. M8.10 (§17.6г): модель справки — модель задачи
// `preprocess` («Локальные модели»), `effective.conn` — id подключения.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  BUDGET_S_RANGE,
  PRE_CHOICES,
  PRE_DEFAULTS,
  PRE_RANGES,
  choiceNotice,
  choiceOf,
  choicePatch,
  defaultsText,
  durationText,
  effectiveText,
  fieldError,
  formOf,
  hasChoices,
  msToSeconds,
  nowText,
  numbersPatch,
  offReasonText,
  parsePreprocess,
  preprocessOutcomeText,
  preprocessSummaryText,
  secondsToMs,
} from '../src/lib/preprocess.ts';
import { KIND_SHORT, num } from '../src/lib/worksText.ts';

test('parse_settings', () => {
  // старый сервер — поля нет: блока нет
  assert.equal(parsePreprocess(undefined), null);
  assert.equal(parsePreprocess(null), null);
  assert.equal(parsePreprocess([1]), null);
  // `effective.conn` — id подключения задачи `preprocess` (M8.10 §17.6г п. 6); прежнего поля
  // `model` у справки нет — его в разборе не остаётся
  const s = parsePreprocess({
    enabled: true,
    model: { protocol: 'openai', vault: 'v:01', model: 'qwen' },
    budget_ms: 45_500,
    max_steps: 6,
    out_tokens: 2000,
    min_prompt_chars: 0,
    effective: { on: true, reason: null, conn: '01M95P000000000000000000AA' },
  });
  assert.deepEqual(s, {
    enabled: true,
    enabled_source: null,
    server_default: null,
    budget_ms: 45_500,
    max_steps: 6,
    out_tokens: 2000,
    min_prompt_chars: 0,
    effective: { on: true, reason: null, conn: '01M95P000000000000000000AA' },
  });
  // мусор и вне диапазона — умолчания; нет `effective` — по выключателю
  const d = parsePreprocess({ enabled: 'да', budget_ms: 29_999, max_steps: 2.5, out_tokens: '1200' });
  assert.deepEqual(d, {
    enabled: false,
    enabled_source: null,
    server_default: null,
    ...PRE_DEFAULTS,
    effective: { on: false, reason: 'off', conn: null },
  });
  assert.deepEqual(parsePreprocess({ enabled: true })?.effective, { on: false, reason: null, conn: null });
  // `conn` не строка или пусто — подключения нет
  assert.equal(parsePreprocess({ effective: { on: true, conn: 5 } })?.effective.conn, null);
  assert.equal(parsePreprocess({ effective: { on: true, conn: '' } })?.effective.conn, null);
});

test('budget_seconds', () => {
  // срок — от 30 до 300 с, по умолчанию 30 (решения владельца 2026-12-04, M8.9 T11)
  assert.equal(PRE_DEFAULTS.budget_ms, 30_000);
  assert.deepEqual(PRE_RANGES.budget_ms, [30_000, 300_000]);
  assert.deepEqual(BUDGET_S_RANGE, [30, 300]);
  assert.match(defaultsText(), /^30 с, /);
  assert.equal(msToSeconds(30_000), 30);
  assert.equal(msToSeconds(45_500), 45.5);
  assert.equal(msToSeconds(30_049), 30);
  assert.equal(secondsToMs(30), 30_000);
  assert.equal(secondsToMs(45.5), 45_500);
  assert.equal(secondsToMs(msToSeconds(120_000)), 120_000);
  assert.equal(secondsToMs(msToSeconds(300_000)), 300_000);
  assert.deepEqual(formOf({ budget_ms: 45_000, max_steps: 3, out_tokens: 1200, min_prompt_chars: 24 }), {
    budget_s: 45,
    max_steps: 3,
    out_tokens: 1200,
    min_prompt_chars: 24,
  });
  assert.equal(durationText(850), '850 мс');
  assert.equal(durationText(4_240), '4,2 с');
  assert.equal(durationText(65_000), '1 мин 5 с');
  assert.equal(durationText(120_000), '2 мин');
  assert.equal(durationText(null), '—');
});

test('numbers_patch', () => {
  const saved = { budget_ms: 30_000, max_steps: 3, out_tokens: 1200, min_prompt_chars: 24 };
  // без изменений — пустая правка; только изменённые поля, бюджет — в мс
  assert.deepEqual(numbersPatch(formOf(saved), saved), { patch: {} });
  assert.deepEqual(numbersPatch({ budget_s: 120, max_steps: 3, out_tokens: '1 500', min_prompt_chars: 24 }, saved), {
    patch: { budget_ms: 120_000, out_tokens: 1500 },
  });
  assert.deepEqual(numbersPatch({ budget_s: '45,5', max_steps: 3, out_tokens: 1200, min_prompt_chars: 0 }, saved), {
    patch: { budget_ms: 45_500, min_prompt_chars: 0 },
  });
  // границы срока — 30 и 300 с: 30 и 300 — без ошибки, 20, 29,9, 300,5 и 301 — ошибка поля
  assert.deepEqual(numbersPatch({ ...formOf(saved), budget_s: 30 }, { ...saved, budget_ms: 45_000 }), {
    patch: { budget_ms: 30_000 },
  });
  assert.deepEqual(numbersPatch({ ...formOf(saved), budget_s: 300 }, saved), {
    patch: { budget_ms: 300_000 },
  });
  for (const budget_s of [20, '29,9', '300,5', 301]) {
    assert.deepEqual(numbersPatch({ ...formOf(saved), budget_s }, saved), {
      errors: { budget_ms: 'Бюджет времени — от 30 до 300 с.' },
    });
  }
  // ошибки — по полям, правки нет
  const bad = numbersPatch({ budget_s: 4, max_steps: 2.5, out_tokens: null, min_prompt_chars: 2001 }, saved);
  assert.deepEqual(bad, {
    errors: {
      budget_ms: 'Бюджет времени — от 30 до 300 с.',
      max_steps: 'Обращений к модели (пока всегда 1) — целое число, от 1 до 12.',
      out_tokens: `Размер справки — целое число, от 300 до ${num(4000)} токенов.`,
      min_prompt_chars: `Порог длины запроса — от 0 до ${num(2000)} символов.`,
    },
  });
  assert.deepEqual(numbersPatch({ budget_s: '', max_steps: 3, out_tokens: 1200, min_prompt_chars: 24 }, saved), {
    errors: { budget_ms: 'Бюджет времени — число секунд, от 30 до 300 с.' },
  });
});

test('server_field_error', () => {
  // 422 вне диапазона — у поля, бюджет — в секундах
  assert.deepEqual(fieldError('preprocess.budget_ms: от 30000 до 300000'), { field: 'budget_ms', text: 'Бюджет времени — от 30 до 300 с.' });
  assert.deepEqual(fieldError('preprocess.max_steps: от 1 до 12'), { field: 'max_steps', text: 'Обращений к модели (пока всегда 1) — от 1 до 12.' });
  // 400 не того типа
  assert.deepEqual(fieldError('preprocess.out_tokens: целое число'), {
    field: 'out_tokens',
    text: `Размер справки — целое число, от 300 до ${num(4000)} токенов.`,
  });
  // 422 включения без модели задачи `preprocess` (текст сервера M8.10 §17.6г п. 3)
  const noModel =
    'Включить нельзя: модель для справки не выбрана — выберите её в строке «Справка к запросу агента» на вкладке «Локальные модели».';
  assert.equal(
    fieldError(
      'preprocess.enabled: нужна модель задачи «Справка к запросу агента» — назначьте подключение в models.for.preprocess (Локальные модели)',
    )?.text,
    noModel,
  );
  // прежний текст сервера до 0.0.35 — то же
  assert.equal(fieldError('preprocess.enabled: нужно подключение модели — preprocess.model или подключение внутренних работ')?.text, noModel);
  assert.equal(
    fieldError('preprocess.enabled: обращения к модели выключены на сервере ([works] model_access = "off")')?.text,
    'Включить нельзя: обращения к модели выключены на сервере (настройка администратора).',
  );
  // поля `preprocess.model` больше нет (400 «поле заменено на models») — не про поле формы
  assert.equal(fieldError('preprocess.model: поле заменено на models — подключения и модели задач в models'), null);
  // не про поле препроцессинга
  assert.equal(fieldError('preprocess: неизвестное поле «x» — enabled, model, budget_ms, max_steps, out_tokens или min_prompt_chars'), null);
  assert.equal(fieldError('works.mode: off, agent или model'), null);
});

test('effective_text', () => {
  const on = { enabled: true, effective: { on: true, reason: null, conn: '01M95P000000000000000000AA' } };
  // имя модели справки — по `effective.conn` (страница находит его в списке подключений)
  assert.equal(effectiveText(on, true, 'Qwen в LAN'), 'Работает: модель «Qwen в LAN».');
  assert.equal(effectiveText(on), 'Работает.');
  assert.equal(
    effectiveText(on, false, 'Qwen в LAN'),
    'Включён (модель «Qwen в LAN»), но подсказки к запросу выключены на странице «Подключение агента» — препроцессинг не запускается.',
  );
  assert.match(effectiveText(on, false), /^Включён, но подсказки к запросу выключены/);
  assert.equal(
    effectiveText({ enabled: false, effective: { on: false, reason: 'off', conn: null } }),
    'Выключен: запрос уходит агенту сразу, с обычными подсказками.',
  );
  const off = (reason: string) => effectiveText({ enabled: true, effective: { on: false, reason, conn: null } });
  assert.equal(off('disabled'), 'Включён, но не действует: внутренние работы выключены на сервере (настройка администратора).');
  assert.equal(off('model_access_off'), 'Включён, но не действует: обращения к модели выключены на сервере (настройка администратора).');
  assert.equal(
    off('no_model'),
    'Включён, но не действует: модель для справки не выбрана — выберите её в строке «Справка к запросу агента» на вкладке «Локальные модели».',
  );
  assert.match(off('blocked'), /администратор запретил отправку/);
  assert.match(off('paused'), /на паузе.*вкладке «Локальные модели»/);
  // каждая причина сервера — своими словами, не ключом
  for (const r of ['disabled', 'model_access_off', 'no_model', 'blocked', 'paused']) assert.notEqual(offReasonText(r), r);
  assert.equal(offReasonText('новая'), 'новая');
});

test('journal_row', () => {
  assert.equal(KIND_SHORT.preprocess, 'препроцессинг запроса');
  const sum = {
    prompt: 'почему падает сборка web',
    steps: 2,
    sources: 9,
    selected: 3,
    note_dropped: false,
    total_ms: 4_240,
    conn: 'own',
  };
  assert.equal(preprocessSummaryText(sum), '«почему падает сборка web» · обращений к модели 2 · найдено 9, выбрано 3 · 4,2 с · своё подключение');
  assert.equal(
    preprocessSummaryText({ ...sum, prompt: '', conn: 'works', note_dropped: true, total_ms: 900 }),
    'обращений к модели 2 · найдено 9, выбрано 3 · 900 мс · подключение внутренних работ · пояснение модели отброшено проверкой',
  );
  // M8.10: подключение строки — id (имя — в столбце «Модель»): в сводке его нет
  assert.equal(
    preprocessSummaryText({ ...sum, conn: '01M95P000000000000000000AA' }),
    '«почему падает сборка web» · обращений к модели 2 · найдено 9, выбрано 3 · 4,2 с',
  );
  assert.equal(preprocessSummaryText(null), '');
  assert.equal(preprocessOutcomeText('ok'), 'справка выдана');
  assert.equal(preprocessOutcomeText('timeout'), 'не уложилась в срок');
  assert.equal(preprocessOutcomeText('empty'), 'ничего нужного не нашлось');
  assert.equal(preprocessOutcomeText('model_error', 'auth', 401), 'ошибка модели: ключ не принят (auth, HTTP 401)');
  assert.equal(preprocessOutcomeText('model_error', null), 'ошибка модели');
  assert.equal(preprocessOutcomeText('model_error', 'unavailable'), 'ошибка модели: модель недоступна (unavailable)');
  // M8.10 §3.1: слота модели не дождались — «модель занята» и у страховки, и у ошибки
  assert.equal(preprocessOutcomeText('model_error', 'busy'), 'ошибка модели: модель занята (busy)');
  assert.equal(
    preprocessOutcomeText('fallback', 'busy'),
    'справка без вердикта модели (лучшие совпадения поиска): модель занята (busy)',
  );
  assert.equal(preprocessOutcomeText('fallback', 'timeout'), 'справка без вердикта модели (лучшие совпадения поиска)');
});

test('three_states', () => {
  // M8.10 §17.5: сервер с признаком шлёт источник положения и умолчание сервера
  const inh = parsePreprocess({ enabled: true, enabled_source: 'server', server_default: true });
  assert.equal(inh?.enabled_source, 'server');
  assert.equal(inh?.server_default, true);
  assert.equal(parsePreprocess({ enabled: false, enabled_source: 'чужое', server_default: 'да' })?.enabled_source, null);
  assert.equal(parsePreprocess({ enabled: false, server_default: 'да' })?.server_default, null);
  // положения и подписи
  assert.deepEqual(
    PRE_CHOICES.map((c) => c.title),
    ['Как на сервере', 'Включена', 'Выключена'],
  );
  const st = (enabled: boolean, enabled_source: 'own' | 'server' | null) => ({ enabled, enabled_source });
  assert.equal(choiceOf(st(true, 'server')), 'server');
  assert.equal(choiceOf(st(false, 'server')), 'server');
  assert.equal(choiceOf(st(true, 'own')), 'on');
  assert.equal(choiceOf(st(false, 'own')), 'off');
  assert.equal(choicePatch('server'), null);
  assert.equal(choicePatch('on'), true);
  assert.equal(choicePatch('off'), false);
  assert.equal(nowText(st(true, 'server')), 'Сейчас: включена (как на сервере)');
  assert.equal(nowText(st(false, 'server')), 'Сейчас: выключена (как на сервере)');
  assert.equal(nowText(st(true, 'own')), 'Сейчас: включена');
  assert.equal(nowText(st(false, 'own')), 'Сейчас: выключена');
  assert.equal(choiceNotice('server'), 'Препроцессинг запроса — как на сервере.');
  // без признака или источника — прежний флажок
  assert.equal(hasChoices(st(true, 'server'), true), true);
  assert.equal(hasChoices(st(true, 'server'), false), false);
  assert.equal(hasChoices(st(true, null), true), false);
  // включена по умолчанию, но без подключения — прежний текст причины
  assert.equal(
    effectiveText({ enabled: true, effective: { on: false, reason: 'no_model', conn: null } }),
    `Включён, но не действует: ${offReasonText('no_model')}.`,
  );
});
