// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Понятные итоги внутренних работ (M7.7, решения 180–184): работа подробно — принятое, отклонённое с
// причиной, отказы и без итога с записью и проектом; причина `bad_json` без текста ответа и
// подсказка рецепта; итог ручного запуска у кнопки.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { JSON_RECIPE_HINT, badJsonHint, hasDetails, jsonFaultText, runOutcomeText, workDetails } from '../src/lib/worksOutcome.ts';

test('works_details_reasons_places', () => {
  const items = [
    { n: 1, target: 'i:a', title: 'Запись А', space_name: 'Проект Альфа' },
    { n: 2, target: 'i:b', title: 'Запись Б', space_name: 'Knowledge' },
    { n: 3, target: 'i:c', title: 'Запись В', space_name: null },
    { n: 4, target: 'i:d', title: 'Запись Г', space_name: 'Проект Альфа' },
  ];
  const d = workDetails({
    kind: 'probes',
    items,
    result: {
      accepted: [{ n: 1, target: 'i:a', rev: 1, item: { question: 'Как назвать?' } }],
      rejected: [{ n: 2, target: 'i:b', rev: 1, reason: 'слов в вопросе 23 — нужно 4–20' }],
      skip: [{ n: 3, target: 'i:c', rev: 1, why: 'вопроса здесь нет' }],
      skipped: [{ n: 4, target: 'i:d', rev: 1 }],
      warnings: ['i:a: проба не записана — повтор вопроса'],
    },
  });
  assert.deepEqual(d.accepted[0], { n: 1, target: 'i:a', title: 'Запись А', space: 'Проект Альфа', text: 'проба: «Как назвать?»', link: 'check' });
  assert.equal(d.rejected[0].text, 'слов в вопросе 23 — нужно 4–20');
  assert.equal(d.rejected[0].space, 'Knowledge');
  assert.equal(d.skip[0].text, 'вопроса здесь нет');
  assert.equal(d.skip[0].space, '');
  assert.equal(d.skipped[0].text, 'исполнитель не вернул итог');
  assert.equal(d.warnings.length, 1);
  assert.ok(hasDetails(d));
  // кандидат в Rules и уборка — «Предложения»; запись — по ссылке, если номера нет
  const r = workDetails({ kind: 'rules', items, result: { accepted: [{ n: null, target: 'i:b', item: { rule: { path: 'w/rule', content: '…' } } }] } });
  assert.equal(r.accepted[0].text, 'кандидат в Rules: w/rule');
  assert.equal(r.accepted[0].title, 'Запись Б');
  assert.equal(r.accepted[0].link, 'proposals');
  const t = workDetails({ kind: 'tidy', items, result: { accepted: [{ n: 1, target: 'i:a', item: { op: { op: 'merge' } } }] } });
  assert.equal(t.accepted[0].text, 'предложение уборки: объединить');
  // пусто — раскрывать нечего
  assert.equal(hasDetails(workDetails({ kind: 'probes', items, result: null })), false);
});

test('works_bad_json_reason_text_and_hint', () => {
  assert.equal(
    jsonFaultText({ kind: 'syntax', line: 2, column: 1, detail: 'лишняя запятая перед } или ]' }),
    'ошибка синтаксиса, строка 2, столбец 1 — лишняя запятая перед } или ]',
  );
  assert.equal(jsonFaultText({ kind: 'no_object', line: null, column: null, detail: null }), 'нет JSON-объекта');
  const d = workDetails({
    kind: 'probes',
    items: [],
    result: {
      json_errors: [
        { attempt: 1, kind: 'syntax', line: 2, column: 1, detail: 'лишняя запятая перед } или ]', at: 'x' },
        { attempt: 2, kind: 'unclosed', line: null, column: null, detail: null, at: 'y' },
      ],
    },
  });
  assert.deepEqual(d.json, [
    'ответ 1: ошибка синтаксиса, строка 2, столбец 1 — лишняя запятая перед } или ]',
    'ответ 2: объект не закрыт — ответ, похоже, оборван',
  ]);
  assert.ok(hasDetails(d));
  assert.equal(workDetails({ kind: 'rules', items: [], result: { error: 'items — массив элементов {n, …}' } }).schema, 'items — массив элементов {n, …}');
  // подсказка рецепта — только без него и не у Anthropic
  assert.equal(badJsonHint('openai', {}), JSON_RECIPE_HINT);
  assert.equal(badJsonHint('openai', null), JSON_RECIPE_HINT);
  assert.equal(badJsonHint('openai', { response_format: { type: 'json_object' } }), '');
  assert.equal(badJsonHint('anthropic', {}), '');
});

test('works_run_outcome_text', () => {
  const k = 'Кандидаты в Rules';
  assert.equal(
    runOutcomeText(k, { mode: 'agent', queued: [], empty_text: 'нет ваших решений-аксиом без кандидата' }),
    'Кандидаты в Rules: работ нет — нет ваших решений-аксиом без кандидата.',
  );
  assert.match(runOutcomeText(k, { mode: 'agent', queued: ['j:1'] }), /в очереди агента — j:1/);
  assert.match(runOutcomeText(k, { mode: 'model', state: 'running' }), /запуск идёт/);
  assert.equal(
    runOutcomeText(k, { mode: 'model', state: 'done', packages: 2 }),
    'Кандидаты в Rules: запуск закончен — 2 пакета, итог — в очереди и журнале отправок.',
  );
  assert.equal(
    runOutcomeText(k, { mode: 'model', state: 'done', packages: 0, empty_text: 'подходящие записи уже отправлены сегодня — следующие пойдут ночью' }),
    'Кандидаты в Rules: работ нет — подходящие записи уже отправлены сегодня — следующие пойдут ночью.',
  );
  assert.match(runOutcomeText(k, { mode: 'model', state: 'failed' }), /не завершился/);
  assert.match(runOutcomeText(k, { mode: 'model', state: null }), /итог запуска неизвестен/);
});
