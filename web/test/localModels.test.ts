// Запуск: npm run test:build (node --test, встроенная поддержка TypeScript).
// «Локальные модели» (M8.10, спецификация §17.6г п. 7; API — `docs/api-compat.md` «Локальные
// модели»): разбор поля `models` настроек, группы задач, тела `PATCH {models}`, новый id после
// «Добавить», проверка имени до отправки, ошибки полей сервера, «вне локальной сети», текст
// подтверждения удаления, паузы исполнителя по подключениям, задачи, которым данные уходят сейчас.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  MODELS_MAX,
  NAME_MAX,
  REFLECTION_TITLE,
  addPatch,
  assignPatch,
  confirmPatch,
  connInput,
  connSummary,
  entryOf,
  externalHost,
  externalWarnings,
  isWorkTask,
  modeErrorText,
  modelFor,
  modelsError,
  nameError,
  newModelId,
  parseModels,
  liveTasks,
  pauseOf,
  strayPauseText,
  strayPauses,
  removePatch,
  removeText,
  suggestName,
  taskGroups,
  tasksText,
  testTaskOf,
  updatePatch,
  type ModelEntry,
} from '../src/lib/localModels.ts';

const A = '01M95P000000000000000000AA';
const B = '01M95P000000000000000000BB';

/** Перечень задач сервера (`models.tasks`) в его порядке; `echo` — только тестовая сборка. */
const TASKS = [
  { key: 'preprocess', title: 'Справка к запросу агента' },
  { key: 'explain', title: 'Объяснения в «Предложениях»' },
  { key: 'probes', title: 'Пробные вопросы ночной проверки' },
  { key: 'rules', title: 'Кандидаты в Rules' },
  { key: 'tidy', title: 'Уборка памяти' },
];

const entry = (id: string, name: string, tasks: string[], extra: Partial<ModelEntry> = {}): ModelEntry => ({
  id,
  name,
  protocol: 'openai',
  vault: 'v:01M95PV0000000000000000001',
  model: 'qwen3',
  auth: 'key',
  max_tokens: 4000,
  token_field: 'auto',
  body_extra: {},
  pinned: { scheme: 'http', host: '192.168.0.5', port: 8080, path: '/v1' },
  host: '192.168.0.5:8080',
  external: false,
  blocked: null,
  tasks,
  ...extra,
});

test('parse_models', () => {
  // сервер без `local_models` — поля нет
  assert.equal(parseModels(undefined), null);
  assert.equal(parseModels(null), null);
  assert.equal(parseModels([]), null);
  const s = parseModels({
    list: [
      entry(A, 'Qwen 3', ['preprocess', 'echo', 'tidy']),
      { ...entry(B, 'Модель справки', []), body_extra: 'мусор' },
      { id: 7, name: 'без строкового id' },
      { id: 'X', model: 'без имени' },
    ],
    for: { preprocess: A, explain: null, probes: 'нет-такого', tidy: A, echo: B },
    tasks: [...TASKS.slice(0, 3), { key: 'echo', title: 'Эхо' }, ...TASKS.slice(3), { key: '', title: 'пусто' }],
  })!;
  // `echo` скрыта, порядок — сервера
  assert.deepEqual(
    s.tasks.map((t) => t.key),
    ['preprocess', 'explain', 'probes', 'rules', 'tidy'],
  );
  // записи без строковых id и имени — пропущены; задачи записи — только известные
  assert.deepEqual(
    s.list.map((m) => [m.id, m.name, m.tasks]),
    [
      [A, 'Qwen 3', ['preprocess', 'tidy']],
      [B, 'Модель справки', []],
    ],
  );
  assert.deepEqual(s.list[1].body_extra, {});
  // модель задачи: id из списка, иначе «не выбрана»; задача без ключа — тоже
  assert.deepEqual(s.for, { preprocess: A, explain: null, probes: null, rules: null, tidy: A });
  assert.equal(modelFor(s, 'preprocess')?.name, 'Qwen 3');
  assert.equal(modelFor(s, 'probes'), null);
  assert.equal(entryOf(s, B)?.name, 'Модель справки');
  assert.equal(entryOf(s, null), null);
  assert.equal(entryOf(s, 'нет'), null);
  // задача без подписи — по ключу
  assert.deepEqual(parseModels({ list: [], for: {}, tasks: [{ key: 'team' }] })!.tasks, [{ key: 'team', title: 'team' }]);
  assert.deepEqual(parseModels({}), { list: [], for: {}, tasks: [] });
});

test('task_groups', () => {
  // справка и объяснения — своими строками, три задачи саморефлексии — группой под общим заголовком
  const g = taskGroups(TASKS);
  assert.deepEqual(
    g.map((x) => [x.title, x.tasks.map((t) => t.key)]),
    [
      [null, ['preprocess']],
      [null, ['explain']],
      [REFLECTION_TITLE, ['probes', 'rules', 'tidy']],
    ],
  );
  assert.equal(REFLECTION_TITLE, 'Саморефлексия памяти');
  // новая задача сервера — своей строкой на своём месте
  assert.deepEqual(
    taskGroups([...TASKS, { key: 'team', title: 'Общая память команды' }]).map((x) => x.tasks.map((t) => t.key)),
    [['preprocess'], ['explain'], ['probes', 'rules', 'tidy'], ['team']],
  );
  assert.equal(isWorkTask('explain'), true);
  assert.equal(isWorkTask('tidy'), true);
  assert.equal(isWorkTask('preprocess'), false);
  assert.equal(tasksText(['preprocess', 'tidy'], TASKS), 'Справка к запросу агента, Уборка памяти');
  assert.equal(tasksText([], TASKS), 'не назначено задачам');
  assert.equal(tasksText(['team'], TASKS), 'team');
  // задача проверки: первая назначенная, иначе строка окна, иначе пробы
  assert.equal(testTaskOf({ tasks: ['preprocess', 'tidy'] }), 'preprocess');
  assert.equal(testTaskOf({ tasks: [] }, 'explain'), 'explain');
  assert.equal(testTaskOf(null), 'probes');
});

test('patch_bodies', () => {
  const m = entry(A, 'Qwen 3', ['tidy'], { body_extra: { response_format: { type: 'json_object' } } });
  const input = connInput(m);
  // только поля входа: без id, name, tasks, pinned, host, external, blocked
  assert.deepEqual(Object.keys(input).sort(), ['auth', 'body_extra', 'max_tokens', 'model', 'protocol', 'token_field', 'vault']);
  // «Добавить» — имя без краевых пробелов; из строки задачи — сразу назначить `"new"`
  assert.deepEqual(addPatch('  Qwen 3 ', input), { add: { name: 'Qwen 3', ...input } });
  assert.deepEqual(addPatch('Qwen 3', input, 'preprocess'), { add: { name: 'Qwen 3', ...input }, for: { preprocess: 'new' } });
  assert.deepEqual(updatePatch(A, ' Новое имя ', input), { update: { id: A, name: 'Новое имя', ...input } });
  // «Подтвердить адрес» — поля входа и `confirm_url`
  assert.deepEqual(confirmPatch(m, 'http://192.168.0.6:8080/v1'), {
    update: { id: A, ...input, confirm_url: 'http://192.168.0.6:8080/v1' },
  });
  assert.deepEqual(removePatch(A), { remove: A });
  assert.deepEqual(assignPatch('tidy', B), { for: { tidy: B } });
  assert.deepEqual(assignPatch('tidy', null), { for: { tidy: null } });
});

test('new_model_id', () => {
  const before = [entry(A, 'Qwen 3', [])];
  const after = [entry(A, 'Qwen 3', []), entry(B, 'Модель справки', ['preprocess'])];
  // по имени: сервер обрезал пробелы; регистр не важен
  assert.equal(newModelId(before, after, '  модель СПРАВКИ '), B);
  // имя не совпало (сервер его изменил) — единственная новая запись
  assert.equal(newModelId(before, after, 'другое'), B);
  // новых нет или их несколько — не угадываем
  assert.equal(newModelId(after, after, 'другое'), null);
  assert.equal(newModelId([], after, 'другое'), null);
});

test('name_check', () => {
  const taken = ['Qwen 3', 'Модель справки'];
  assert.equal(nameError('Gemma', taken), null);
  assert.equal(nameError('  ', taken), `Имя подключения — от 1 до ${NAME_MAX} символов.`);
  // 60 символов кириллицы — можно, 61 — нет (символы, а не байты)
  assert.equal(nameError('ж'.repeat(60), taken), null);
  assert.equal(nameError('ж'.repeat(61), taken), 'Имя подключения — от 1 до 60 символов.');
  // управляющие символы (перевод строки, табуляция) — нельзя, как у сервера
  assert.equal(nameError('Qwen\nновая', taken), 'Имя подключения — одной строкой, без табуляции.');
  assert.equal(nameError('Qwen\tновая', taken), 'Имя подключения — одной строкой, без табуляции.');
  // уникально без учёта регистра
  assert.equal(nameError(' qwen 3 ', taken), 'Подключение «qwen 3» уже есть — имя должно быть уникальным.');
  // имя по умолчанию — по модели; занятое — с номером
  assert.equal(suggestName(' qwen3-30b ', taken), 'qwen3-30b');
  assert.equal(suggestName('Qwen 3', taken), 'Qwen 3 (2)');
  assert.equal(suggestName('Qwen 3', [...taken, 'qwen 3 (2)']), 'Qwen 3 (3)');
  assert.equal(suggestName('', []), 'Модель');
  assert.equal([...suggestName('я'.repeat(80), [])].length, 56);
  assert.equal(MODELS_MAX, 8);
});

test('server_errors', () => {
  assert.deepEqual(modelsError('models.new.name: подключение «Qwen 3» уже есть — имя должно быть уникальным'), {
    field: 'name',
    text: 'Имя подключения: подключение «Qwen 3» уже есть — имя должно быть уникальным',
  });
  assert.deepEqual(modelsError(`models.${A}.vault: в личном Vault нет записи «x» — имя записи или v:<id>`), {
    field: 'vault',
    text: 'Запись Vault: в личном Vault нет записи «x» — имя записи или v:<id>',
  });
  assert.deepEqual(modelsError('models.new: не больше 8 подключений — удалите ненужное'), {
    field: null,
    text: 'не больше 8 подключений — удалите ненужное',
  });
  assert.deepEqual(modelsError(`models.for.tidy: нет подключения «${B}» в списке models`), {
    field: null,
    text: `нет подключения «${B}» в списке models`,
  });
  assert.equal(modelsError('works.mode: off, agent или model'), null);
  // режим «модель» без модели задачи вида (422 сервера) — задачи подписями
  assert.equal(
    modeErrorText(
      'works.mode: режим model требует модели задачи — не выбрана у explain, rules: назначьте подключение в models.for (Локальные модели)',
      TASKS,
    ),
    'Режим «модель» — только у работ с моделью задачи: модель не выбрана — Объяснения в «Предложениях», Кандидаты в Rules. ' +
      'Выберите её на вкладке «Локальные модели» или оставьте этим работам другой режим.',
  );
  assert.equal(modeErrorText('works.mode: режим model выключен на сервере ([works] model_access = "off")', TASKS), null);
  // предупреждения ответа: «вне LAN» по id
  const w = externalWarnings(['works_model_external: old', `models_external: ${A} api.example.com:8443`, 'другое']);
  assert.deepEqual([...w], [[A, 'api.example.com:8443']]);
  assert.equal(externalWarnings(undefined).size, 0);
});

test('external_and_summary', () => {
  assert.equal(externalHost(entry(A, 'a', [], { host: 'api.example.com', external: true })), 'api.example.com');
  assert.equal(externalHost(entry(A, 'a', [], { host: null, external: true })), 'адрес подключения');
  assert.equal(externalHost(entry(A, 'a', [])), null);
  assert.equal(externalHost(null), null);
  assert.equal(connSummary(entry(A, 'a', [])), 'OpenAI-совместимый (Chat Completions) · http://192.168.0.5:8080/v1 · модель qwen3');
  assert.equal(
    connSummary({ ...entry(A, 'a', []), protocol: 'anthropic', pinned: undefined, host: null }),
    'Anthropic Messages · адрес не закреплён · модель qwen3',
  );
});

test('remove_text', () => {
  assert.equal(
    removeText(entry(A, 'Qwen 3', []), TASKS),
    'Подключение «Qwen 3» удалится; задачам оно не назначено. Запись Vault останется; подключение можно добавить заново.',
  );
  assert.equal(
    removeText(entry(A, 'Qwen 3', ['preprocess', 'tidy']), TASKS),
    'Подключение «Qwen 3» удалится, у задач не останется модели: Справка к запросу агента, Уборка памяти. ' +
      'Режим «модель» у этих работ перестанет действовать, пока не выберете другую модель. ' +
      'Справка к запросу агента перестанет действовать — агент получит обычные подсказки. ' +
      'Запись Vault останется; подключение можно добавить заново.',
  );
  assert.doesNotMatch(removeText(entry(A, 'Qwen 3', ['preprocess']), TASKS), /Режим «модель»/);
  assert.doesNotMatch(removeText(entry(A, 'Qwen 3', ['probes']), TASKS), /Справка к запросу агента перестанет/);
});

test('pauses_per_connection', () => {
  // M8.10, волна исправлений: пауза — своя у каждого подключения (`works.pauses`)
  const s = { list: [entry(A, 'Qwen 3', ['probes']), entry(B, 'Kimi', ['tidy'])] };
  const pause = { class: 'vault_changed', since: '2026-12-06T10:00:00Z', from: 'http://a/v1', to: 'http://b/v1' };
  const pa = { ...pause, model_id: A };
  const pb = { class: 'auth', since: '2026-12-06T11:00:00Z', model_id: B };
  assert.equal(pauseOf([], A), null);
  assert.equal(pauseOf([pa, pb], A), pa);
  assert.equal(pauseOf([pa, pb], B), pb);
  assert.equal(pauseOf([pa], B), null);
  assert.deepEqual(strayPauses([pa, pb], s), []);
  // подключения паузы нет в списке (удалено, гонка правок) или его нет вовсе — общим блоком
  const gone = { ...pause, model_id: '01M95P000000000000000000CC' };
  const none = { ...pause, model_id: null };
  assert.deepEqual(strayPauses([pa, gone, none, pause], s), [gone, none, pause]);
  // совет общего блока — без «Подтвердить адрес»: снимет любая правка подключений или задач
  // (рецензия T13д, Minor 2); без подключения пауза держит все задачи, с удалённым — ничьи
  const lift = 'Снимет её любая правка ниже: сохранение подключения, выбор модели у задачи или удаление подключения.';
  assert.equal(strayPauseText(none), `Подключения у этой паузы нет — пока она стоит, задачи моделей не идут. ${lift}`);
  assert.equal(strayPauseText(pause), strayPauseText(none));
  assert.equal(strayPauseText(gone), `Подключение этой паузы удалено — задачи других подключений она не останавливает. ${lift}`);
});

test('live_tasks_of_connection', () => {
  // рецензия T13д, Minor 3: «уходят» — задача действует сейчас, иначе «уйдут»
  const m = entry(A, 'Внешняя', ['preprocess', 'probes', 'tidy']);
  const eff = { probes: { mode: 'model' }, tidy: { mode: 'off' } };
  assert.deepEqual(liveTasks(m, eff, A), ['preprocess', 'probes']);
  // справка действует на другом подключении или выключена; вид не в режиме «модель» (пауза)
  assert.deepEqual(liveTasks(m, eff, B), ['probes']);
  assert.deepEqual(liveTasks(m, { probes: { mode: 'off' } }, null), []);
  assert.deepEqual(liveTasks(m, {}, null), []);
});
