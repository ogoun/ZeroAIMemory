// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// Карточка предложения уборки (M7.5, спецификация §8.8 п. 1): текст операций и сигналов, дифф
// `merge` (`keep` против `text` или `drop`), `stale` — «Применить» недоступно с объяснением, поля и
// тело окна «Применить», отказ 409.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  STALE_TEXT,
  VERIFY_CONSEQUENCE,
  appliedText,
  applyBody,
  applyForm,
  conflictText,
  decideState,
  decidedLine,
  decisionButtons,
  humanDecisionText,
  lineDiff,
  mergeDiff,
  opShort,
  opText,
  ruleButtons,
  signalText,
  tidyTitle,
  type TidyFields,
  type TidyRecord,
} from '../src/lib/tidyCard.ts';

const rec = (ref: string, title: string, l1: string, extra: Partial<TidyRecord> = {}): TidyRecord => ({
  ref,
  rev: 1,
  kind: 'insight',
  insight_kind: 'gotcha',
  title,
  l1,
  status: 'active',
  certainty: null,
  human_decision: false,
  ...extra,
});

const A = rec('i:A', 'Сборка падает без кэша', 'Сборка падает без кэша.\nЧистить target.');
const B = rec('i:B', 'Сборка падает без кэша моделей', 'Сборка падает без кэша моделей.\nЧистить target.', { certainty: 'axiom', human_decision: true });

const card = (op: TidyFields['op'], extra: Partial<TidyFields> = {}): TidyFields => ({
  status: 'proposed',
  candidate: 'near_duplicate',
  signals: [{ name: 'cosine', value: '0.85' }],
  records: [A, B],
  op,
  stale: false,
  ...extra,
});

test('tidy_op_texts', () => {
  const merge = card({ op: 'merge', keep: 'i:A', drop: 'i:B', text: 'Объединённый текст.' });
  assert.equal(tidyTitle(merge), 'Почти-дубли: «Сборка падает без кэша» и «Сборка падает без кэша моделей»');
  assert.equal(
    opText(merge),
    'Объединить: «Сборка падает без кэша» (i:A) замещается новой записью с объединённым текстом, «Сборка падает без кэша моделей» (i:B) отзывается как дубль.',
  );
  assert.equal(
    opText(card({ op: 'merge', keep: 'i:A', drop: 'i:B' })),
    'Объединить: «Сборка падает без кэша моделей» (i:B) отзывается как дубль «Сборка падает без кэша» (i:A); текст i:A не меняется.',
  );
  assert.equal(opShort(merge), 'Объединить: «Сборка падает без кэша моделей»');
  const one = { records: [A] };
  assert.equal(opText({ ...one, op: { op: 'retract', target: 'i:A' } }), 'Отозвать «Сборка падает без кэша» (i:A): запись остаётся в истории со статусом «отозвана».');
  assert.equal(opText({ ...one, op: { op: 'revisit', target: 'i:A' } }), 'Отправить «Сборка падает без кэша» (i:A) на пересмотр (статус «на пересмотре»).');
  assert.equal(
    opText({ ...one, op: { op: 'triggers', target: 'i:A', triggers: [{ type: 'keyword', pattern: 'кэш' }, { type: 'file_glob', pattern: 'build/**', tools: ['Edit'] }] } }),
    'Заменить триггеры «Сборка падает без кэша» (i:A): keyword «кэш»; file_glob «build/**» (Edit).',
  );
  assert.equal(opText({ ...one, op: { op: 'triggers', target: 'i:A', triggers: [] } }), 'Заменить триггеры «Сборка падает без кэша» (i:A): без триггеров.');
  assert.equal(opText({ records: [], op: { op: 'term', title: 'Кэш', definition: 'Каталог моделей.', aliases: ['cache'] } }), 'Новый термин «Кэш»: Каталог моделей. Псевдонимы: cache.');
  assert.equal(opText({ records: [rec('t:T', 'Кэш', 'Каталог.', { kind: 'term' })], op: { op: 'term', target: 't:T', aliases: ['cache', 'кеш'] } }), 'Псевдонимы к термину «Кэш» (t:T): cache, кеш.');
  assert.equal(opText({ ...one, op: { op: 'append', target: 'i:A', text: 'x' } }), 'Дописать к «Сборка падает без кэша» (i:A) текст ниже.');
  // ссылка вне кандидата — как есть
  assert.equal(opText({ ...one, op: { op: 'retract', target: 'i:Z' } }), 'Отозвать i:Z: запись остаётся в истории со статусом «отозвана».');
  assert.equal(humanDecisionText(merge), '«Сборка падает без кэша моделей» (i:B) — решение человека (axiom): меняйте её, только если она явно ошибочна.');
  assert.equal(humanDecisionText({ records: [A] }), '');
});

test('tidy_signal_texts', () => {
  assert.equal(signalText({ name: 'cosine', value: '0.85' }), 'Сходство по смыслу (косинус): 0,85');
  assert.equal(signalText({ name: 'contradicts_days', value: '1' }), 'Противоречие не разрешено 1 сутки');
  assert.equal(signalText({ name: 'contradicts_days', value: '5' }), 'Противоречие не разрешено 5 суток');
  assert.equal(signalText({ name: 'revisit_days', value: '21' }), 'На пересмотре 21 сутки');
  assert.equal(signalText({ name: 'stale_refs', value: '2' }), 'Изменились связанные файлы: 2');
  assert.equal(signalText({ name: 'probe_fails', value: '3' }), 'Не находится 3 ночных прогона подряд');
  assert.equal(signalText({ name: 'question', value: 'Где кэш?' }), 'Вопрос пробы: «Где кэш?»');
  assert.equal(signalText({ name: 'shown', value: '12' }), 'Показов подсказкой: 12');
  assert.equal(signalText({ name: 'same_name', value: 'кэш' }), 'Совпадает имя термина: «кэш»');
  assert.equal(signalText({ name: 'future', value: 'x' }), 'future: x');
});

test('tidy_line_diff', () => {
  assert.equal(lineDiff('a\nb\n', 'a\nb', 'x', 'y'), '');
  assert.equal(lineDiff('a\nb\nc', 'a\nB\nc\nd', 'keep', 'text'), '--- keep\n+++ text\n@@ -1,3 +1,4 @@\n a\n-b\n+B\n c\n+d\n');
  // строка, начинающаяся с «--», после шапки — удалённая, а не шапка
  assert.equal(lineDiff('-- x', '', 'k', 't'), '--- k\n+++ t\n@@ -1,1 +1,0 @@\n--- x\n');
});

test('tidy_merge_diff', () => {
  const withText = card({ op: 'merge', keep: 'i:A', drop: 'i:B', text: 'Сборка падает без кэша.\nЧистить target и models.' });
  // L1 предложения, тела не загружены
  let d = mergeDiff(withText)!;
  assert.equal(d.against, 'text');
  assert.match(d.diff, /^--- i:A \(L1\)\n\+\+\+ объединённый текст\n/);
  assert.match(d.diff, /\n-Чистить target\.\n\+Чистить target и models\.\n$/);
  // полное тело keep и правка человеком в окне
  d = mergeDiff(withText, { 'i:A': 'Сборка падает без кэша.\nЧистить target.\nПодробно.' }, 'Сборка падает без кэша.')!;
  assert.match(d.diff, /^--- i:A\n/);
  assert.match(d.diff, /\n-Чистить target\.\n-Подробно\.\n$/);
  assert.match(d.caption, /^Что станет с «Сборка падает без кэша» \(i:A\): было — стало/);
  // без текста — keep против drop
  d = mergeDiff(card({ op: 'merge', keep: 'i:A', drop: 'i:B' }))!;
  assert.equal(d.against, 'drop');
  assert.match(d.diff, /^--- i:A \(L1\)\n\+\+\+ i:B \(L1\)\n/);
  assert.match(d.caption, /^Чем различаются «Сборка падает без кэша» \(i:A\) и «Сборка падает без кэша моделей» \(i:B\)/);
  // набранный текст у merge без текста — против него; пустой — снова drop
  assert.equal(mergeDiff(card({ op: 'merge', keep: 'i:A', drop: 'i:B' }), {}, 'Новое.')!.against, 'text');
  assert.equal(mergeDiff(card({ op: 'merge', keep: 'i:A', drop: 'i:B' }), {}, '  ')!.against, 'drop');
  assert.equal(mergeDiff(card({ op: 'retract', target: 'i:A' })), null);
});

test('tidy_stale_apply_disabled', () => {
  assert.deepEqual(decideState({ status: 'proposed', stale: false }), { show: true, apply: true, why: '' });
  assert.deepEqual(decideState({ status: 'proposed', stale: true }), { show: true, apply: false, why: STALE_TEXT });
  assert.deepEqual(decideState({ status: 'stale', stale: true }), { show: false, apply: false, why: STALE_TEXT });
  assert.deepEqual(decideState({ status: 'accepted', stale: false }), { show: false, apply: false, why: '' });
  assert.match(STALE_TEXT, /^Запись изменилась после предложения — применить нельзя/);
  assert.equal(conflictText('stale'), STALE_TEXT);
  assert.equal(conflictText('not_open', 'declined'), 'Предложение уже решено (declined) — обновите карточку.');
  assert.equal(conflictText('path_taken'), null);
});

test('tidy_apply_form_and_body', () => {
  const m = applyForm(card({ op: 'merge', keep: 'i:A', drop: 'i:B', text: 'Объединённый.' }));
  assert.equal(m.kind, 'text');
  assert.equal(m.initial, 'Объединённый.');
  assert.equal(m.required, true);
  assert.deepEqual(applyBody(m, ' Объединённый. '), {});
  assert.deepEqual(applyBody(m, 'Поправленный.'), { text: 'Поправленный.' });
  assert.throws(() => applyBody(m, '  '), /пустой текст/);
  const bare = applyForm(card({ op: 'merge', keep: 'i:A', drop: 'i:B' }));
  assert.equal(bare.required, false);
  assert.deepEqual(applyBody(bare, ''), {});
  assert.deepEqual(applyBody(bare, 'Свой текст.'), { text: 'Свой текст.' });
  const ap = applyForm({ records: [A], op: { op: 'append', target: 'i:A', text: 'Дописка.' } });
  assert.deepEqual([ap.kind, ap.label, ap.initial, ap.required], ['text', 'Дописать', 'Дописка.', true]);
  const rt = applyForm({ records: [A], op: { op: 'retract', target: 'i:A' } });
  assert.deepEqual([rt.kind, rt.danger], ['confirm', true]);
  assert.deepEqual(applyBody(rt, 'x'), {});
  assert.deepEqual([applyForm({ records: [A], op: { op: 'revisit', target: 'i:A' } }).kind, applyForm({ records: [A], op: { op: 'revisit', target: 'i:A' } }).danger], ['confirm', false]);
  assert.match(appliedText({ op: 'merge', keep: 'i:A', drop: 'i:B' }, false), /^Применено: дубль отозван/);
  assert.match(appliedText({ op: 'merge', keep: 'i:A', drop: 'i:B' }, true), /^Применено: записи объединены/);
  assert.match(appliedText({ op: 'retract', target: 'i:A' }, false, ['i:B не отозван']), /запись отозвана.*Внимание: i:B не отозван\./);
});

// ---- M7.7 (§13.3, решения 185, 186): кнопки решения и строка статуса ----

const stale = (op: TidyFields['op'], extra: Partial<TidyFields> = {}): TidyFields => ({
  status: 'proposed',
  candidate: 'stale',
  signals: [{ name: 'stale_refs', value: '1' }],
  records: [rec('i:A', 'Страж HTTP-клиента', 'L1', { insight_kind: 'gotcha', created_at: '2026-11-16T04:54:00Z' })],
  op,
  stale: false,
  ...extra,
});

test('tidy_decision_buttons_by_op', () => {
  // revisit у «возможно устарело» со ссылками: «Запись верна» подтверждает ссылки
  let b = decisionButtons(stale({ op: 'revisit', target: 'i:A' }));
  assert.equal(b.apply.label, 'Отправить ловушку на пересмотр');
  assert.equal(b.decline.label, 'Запись верна');
  assert.equal(b.decline.verify, true);
  assert.equal(b.decline.consequence, VERIFY_CONSEQUENCE);
  // retract: «Отозвать ловушку»; у устаревшей — «Запись верна», иначе «Не отзывать»
  b = decisionButtons(stale({ op: 'retract', target: 'i:A' }));
  assert.equal(b.apply.label, 'Отозвать ловушку');
  assert.equal(b.decline.label, 'Запись верна');
  b = decisionButtons({ ...stale({ op: 'retract', target: 'i:A' }), candidate: 'noisy', signals: [] });
  assert.equal(b.decline.label, 'Не отзывать');
  assert.equal(b.decline.verify, false);
  // факты карточки сильнее сигнала: ссылки уже подтверждены — без подтверждения
  b = decisionButtons(stale({ op: 'revisit', target: 'i:A' }, { record_facts: [{ ref: 'i:A', live: true, files: [{ path: 'a.rs', state: 'ok' }] }] }));
  assert.equal(b.decline.verify, false);
  // append и confirm устаревшей — ссылки подтверждаются вместе с операцией
  b = decisionButtons(stale({ op: 'append', target: 'i:A', text: 'x' }));
  assert.equal(b.apply.label, 'Дописать в ловушку');
  assert.equal(b.decline.label, 'Не дописывать');
  assert.equal(b.applyVerify, true);
  assert.match(b.apply.consequence, /ссылки на файлы подтверждаются/);
  b = decisionButtons(stale({ op: 'confirm', target: 'i:A', evidence: 'i:B' }, { related: [rec('i:B', 'Аудит до вызова', 'L1', { certainty: 'theorem' })] }));
  assert.equal(b.apply.label, 'Подтвердить гипотезу');
  assert.equal(b.decline.label, 'Не подтверждать');
  assert.match(b.apply.consequence, /«Аудит до вызова»/);
  // merge, triggers, term
  const pair: TidyFields = { ...stale(null), candidate: 'near_duplicate', signals: [], records: [A, B] };
  b = decisionButtons({ ...pair, op: { op: 'merge', keep: 'i:A', drop: 'i:B' } });
  assert.deepEqual([b.apply.label, b.decline.label], ['Объединить в одну', 'Это разные записи']);
  b = decisionButtons({ ...pair, candidate: 'noisy', op: { op: 'triggers', target: 'i:A', triggers: [] } });
  assert.equal(b.apply.label, 'Заменить триггеры ловушки');
  assert.equal(b.decline.label, 'Оставить прежние');
  b = decisionButtons({ ...pair, op: { op: 'term', title: 'Окно' } });
  assert.deepEqual([b.apply.label, b.decline.label], ['Добавить термин', 'Не добавлять']);
  // «удалить» в подписях нет — удаления нет
  for (const op of ['merge', 'retract', 'revisit', 'triggers', 'term', 'append', 'confirm']) {
    const x = decisionButtons(stale({ op, target: 'i:A' }));
    assert.ok(!/удал/i.test(`${x.apply.label} ${x.decline.label}`), op);
  }
});

test('tidy_decided_line_and_rule_buttons', () => {
  const f = stale({ op: 'retract', target: 'i:A' });
  assert.equal(decidedLine(f, 'decline'), 'Отклонено: «Страж HTTP-клиента».');
  assert.equal(decidedLine(f, 'decline', true), 'Запись верна: «Страж HTTP-клиента» — ссылки на файлы подтверждены.');
  assert.equal(decidedLine(f, 'apply'), 'Отозвано: «Страж HTTP-клиента».');
  assert.equal(decidedLine(stale({ op: 'confirm', target: 'i:A' }), 'apply'), 'Гипотеза подтверждена: «Страж HTTP-клиента».');
  const r = ruleButtons(152, 'all', '');
  assert.equal(r.add.label, 'Добавить в Rules');
  assert.equal(r.add.consequence, 'правило будет в каждой сессии всех ваших проектов: ~152 токена');
  assert.equal(r.decline.label, 'Не добавлять');
  assert.equal(r.decline.consequence, 'Rules не меняются; источник больше не предлагается');
  assert.equal(ruleButtons(null, 'all', '').add.consequence, 'правило будет в каждой сессии всех ваших проектов');
  // операция confirm — текстом, в «Применено»
  const c = stale({ op: 'confirm', target: 'i:A', evidence: 'i:B' }, { related: [rec('i:B', 'Аудит', 'L1', { certainty: 'theorem' })] });
  assert.match(opText(c), /^Подтвердить гипотезу «Страж HTTP-клиента» \(i:A\): надёжность станет theorem, доказательство — более поздняя запись «Аудит» \(i:B\)\.$/);
  assert.match(appliedText(c.op, false), /гипотеза подтверждена/);
});
