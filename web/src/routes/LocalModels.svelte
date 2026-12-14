<script lang="ts">
  // «Локальные модели» (#/models; M8.10, спецификация §17.6г п. 7; ленивый чанк; сервер — признак
  // `local_models`, без него — строка «Сервер старее 0.0.35»): всё, что связано с подключёнными
  // моделями пользователя, — в одном месте.
  // - «Подключения» — список (имя, хост, модель, «вне локальной сети», задачи), «Добавить»,
  //   «Изменить» (окно `ModelConnDialog` с полем имени), «Проверить» (ёмкость точки — слоты сервера
  //   модели), «Удалить» (окно-подтверждение с перечнем задач, §17.6г п. 4). Паузы исполнителя —
  //   своя у каждого подключения (`works.pauses`, `model_id`; сервер без поля — одна `works.pause`)
  //   с «Подтвердить адрес»; подключения паузы нет в списке (пауза до переноса, гонка правок) —
  //   общим блоком с советом, что её снимет любая правка подключений или задач. Плашка «вне
  //   локальной сети» различает «уходят» (задача подключения действует) и «уйдут» (пауза, режим
  //   не «модель», справка выключена).
  // - «Задачи» — строка на задачу перечня сервера (группа «Саморефлексия памяти» — три строки под
  //   общим заголовком): выбор модели или «не выбрана» (сразу, правило Д §6.14), «Проверить» с
  //   задачей строки (полоса слотов сервера) [решение исполнителя M8.10]; у работ — действующий
  //   режим исполнителя со ссылкой на «Внутренние работы»; у справки к запросу агента — весь блок с
  //   «Подключения агента» (M8.4 §2, три положения §17.5, пределы).
  // - «Токены моделей» (предел — окно «Предел токенов») и свёрнутый по умолчанию журнал вызовов с
  //   числом записей в заголовке и именем модели — с «Внутренних работ».
  // У администратора — выбор пользователя (`#/models?user=<id>`): та же страница по его настройкам,
  // Vault, токенам и журналу, правки — от имени администратора (аудит) [решение исполнителя M8.10].
  // Точку паузы в шапке ставит только своя страница. Смену пользователя страница не переживает —
  // оболочка монтирует её заново (`{#key}`).
  import { onMount, tick } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import ModelConnDialog from '../components/ModelConnDialog.svelte';
  import Notice from '../components/Notice.svelte';
  import WorksLimitDialog from '../components/WorksLimitDialog.svelte';
  import { ApiError, errorText, isAdminSession, listVault, serverFeatures, type Me, type User, type VaultItem } from '../lib/api';
  import { attention } from '../lib/attention.svelte';
  import {
    MODELS_MAX,
    PREPROCESS_TASK,
    addPatch,
    assignPatch,
    confirmPatch,
    connSummary,
    entryOf,
    externalHost,
    externalWarnings,
    isWorkTask,
    modelFor,
    modelsError,
    newModelId,
    parseModels,
    liveTasks,
    pauseOf,
    strayPauseText,
    strayPauses,
    removePatch,
    removeText,
    taskGroups,
    tasksText,
    testTaskOf,
    updatePatch,
    type ModelConnBody,
    type ModelEntry,
    type ModelTestBody,
    type ModelsPatch,
    type ModelsSettings,
    type ModelTask,
  } from '../lib/localModels';
  import {
    BUDGET_S_RANGE,
    PRE_CHOICES,
    PRE_DEFAULTS,
    PRE_RANGES,
    PREPROCESS_KIND,
    choiceNotice,
    choiceOf,
    choicePatch,
    defaultsText,
    effectiveText,
    fieldError,
    formOf,
    hasChoices,
    msToSeconds,
    nowText,
    numbersPatch,
    parsePreprocess,
    preprocessOutcomeText,
    preprocessSummaryText,
    type PreChoice,
    type PreprocessField,
    type PreprocessForm,
    type PreprocessNumber,
    type PreprocessSettings,
  } from '../lib/preprocess';
  import { go, href } from '../lib/router';
  import { localTime } from '../lib/time';
  import { viewport } from '../lib/viewport.svelte';
  import {
    patchModels,
    patchPreprocess,
    testModel,
    workCalls,
    worksSettings,
    worksUsage,
    type ModelTest,
    type SettingsSaved,
    type WorkCall,
    type WorksLimits,
    type WorksSettings,
    type WorksUsage,
  } from '../lib/worksApi';
  import {
    CALL_NO_MS_HINT,
    KIND_SHORT,
    MODE_TITLE,
    PAUSE_TITLE,
    blockedText,
    callDurationText,
    callMsText,
    callTokensText,
    limitsText,
    num,
    outcomeText,
    pauseHint,
    pausesOf,
    reasonText,
    testFailText,
    usageText,
    withSlots,
    type WorksMode,
  } from '../lib/worksText';
  import { jsonFaultText } from '../lib/worksOutcome';

  let {
    me,
    users = [],
    user = null,
    onexpired,
  }: {
    me: Me;
    /** Пользователи сервера (администратор): выбор пользователя и его имя. */
    users?: User[];
    /** Пользователь страницы из адреса (`?user=`); `null` — свой. */
    user?: string | null;
    onexpired: () => void;
  } = $props();

  let admin = $derived(isAdminSession(me));
  /** Чужой пользователь страницы — только у администратора (сервер чужое иначе не отдаст: 403). */
  let target = $derived<string | null>(admin && user && user !== me.user_id ? user : null);
  let targetName = $derived(target ? (users.find((u) => u.id === target)?.name ?? target) : '');
  let phone = $derived(viewport.current === 'phone');

  /** Сервер с локальными моделями (`local_models`); `null` — ещё не узнали (или `/health` не
   * ответил — страница всё равно читает настройки). */
  let modelsOk = $state<boolean | null>(null);
  /** Три положения справки (`preprocess_server_default`, M8.10 §17.5). */
  let preServerOk = $state(false);

  /** Ответ настроек целиком: `works`, `models`, `preprocess`, `hooks`. */
  let works = $state<WorksSettings | null>(null);
  let models = $state<ModelsSettings | null>(null);
  let hooksPrompt = $state(true);
  let usage = $state<WorksUsage | null>(null);
  let calls = $state<WorkCall[]>([]);
  let days = $state(7);
  let vault = $state<VaultItem[]>([]);
  let vaultLocked = $state('');
  let error = $state('');
  let callsError = $state('');
  let loaded = $state(false);

  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  /** Ответ настроек (`GET` или `PATCH`): нужное странице. */
  type Saved = { works: WorksSettings; models?: unknown; preprocess?: unknown; hooks?: { prompt?: boolean } };

  /** Ответ настроек — на страницу; `keepForm` — набранные пределы справки не сбрасываются. Точка
   * паузы в шапке — только своей страницы. */
  function apply(s: Saved, keepForm = true) {
    works = s.works;
    models = parseModels(s.models);
    hooksPrompt = s.hooks?.prompt ?? true;
    showPre(s, keepForm);
    if (!target) attention.pause = pausesOf(s.works)[0]?.class ?? null;
  }

  async function loadSettings() {
    apply(await worksSettings(target));
  }

  async function loadUsage() {
    usage = await worksUsage(target);
  }

  async function loadCalls() {
    callsError = '';
    try {
      calls = (await workCalls(days, target)).calls;
    } catch (e) {
      if (expired(e)) return;
      callsError = errorText(e);
    }
  }

  async function loadVault() {
    try {
      const v = await listVault(target ?? me.user_id, 'knowledge');
      vault = v.items;
      vaultLocked = v.locked ? (v.reason ?? 'Vault заблокирован') : '';
    } catch (e) {
      if (expired(e)) return;
      vault = [];
    }
  }

  async function load() {
    error = '';
    try {
      await Promise.all([loadSettings(), loadUsage(), loadCalls(), loadVault()]);
    } catch (e) {
      if (expired(e)) return;
      error = errorText(e);
    }
    loaded = true;
  }

  onMount(() => {
    serverFeatures()
      .then((f) => {
        modelsOk = f.includes('local_models');
        preServerOk = f.includes('preprocess_server_default');
        if (modelsOk) void load();
      })
      .catch(() => {
        modelsOk = null;
        void load();
      });
  });

  /** Выбор пользователя (администратор): своя страница — без `?user=`. */
  function pickUser(e: Event) {
    const v = (e.currentTarget as HTMLSelectElement).value;
    go({ name: 'models', user: v === me.user_id ? null : v });
  }

  /** Отказ правки `models` текстом для человека: поле подключения — «Имя подключения: …». */
  function modelsFail(e: unknown): string {
    if (e instanceof ApiError && (e.status === 400 || e.status === 422)) return modelsError(e.message)?.text ?? errorText(e);
    return errorText(e);
  }

  /** 409 `vault_changed`: адрес записи изменили после закрепления. */
  function changeOf(e: unknown): { was: string; now: string } | null {
    if (!(e instanceof ApiError) || e.status !== 409 || e.problem?.code !== 'vault_changed') return null;
    return { was: String(e.problem.was ?? '?'), now: String(e.problem.now ?? '?') };
  }

  const taskTitle = (k: string) => models?.tasks.find((t) => t.key === k)?.title ?? k;
  /** Хост вне LAN из предупреждения ответа — строкой итога. */
  const extNote = (host: string | undefined) =>
    host ? ` Адрес вне локальной сети (${host}): данные памяти будут уходить этому поставщику.` : '';

  // ---- подключения ----

  let connDlg = $state<ModelConnDialog>();
  /** Итог раздела «Подключения» и его ошибка; фокус после окон — сюда. */
  let connNotice = $state('');
  let connError = $state('');
  let connBox = $state<HTMLElement | null>(null);
  let busy = $state(false);

  /** Сохранить подключение из окна: новое (с назначением задаче строки, откуда открыто окно),
   * правку полей или только имени (переименование адрес не проверяет и паузу не снимает). */
  async function saveConn(
    current: ModelEntry | null,
    name: string,
    body: ModelConnBody,
    fields: boolean,
    task: string | null,
  ): Promise<{ text: string; entry: ModelEntry | null } | null> {
    const before = models?.list ?? [];
    const had = current ? pauseOf(pauses, current.id) : null;
    let patch: ModelsPatch;
    if (!current) patch = addPatch(name, body, task);
    else if (!fields && !body.confirm_url) patch = { update: { id: current.id, name } };
    else patch = updatePatch(current.id, name, body);
    let r: SettingsSaved;
    try {
      r = await patchModels(patch, target);
    } catch (e) {
      if (expired(e)) return null;
      const ch = changeOf(e);
      if (ch) {
        void loadSettings();
        throw new Error(
          `Адрес записи изменён после сохранения: был ${ch.was} → стал ${ch.now}. Подтвердите новый адрес («Подтвердить адрес» у подключения) или верните прежний в записи Vault.`,
        );
      }
      throw new Error(modelsFail(e));
    }
    apply(r);
    const after = models?.list ?? [];
    const id = current?.id ?? newModelId(before, after, name);
    const entry = entryOf({ list: after }, id);
    const shown = entry?.name ?? name;
    const lifted = had && current && !pauseOf(pausesOf(r.works), current.id) ? ', пауза снята' : '';
    const ext = extNote(id ? externalWarnings(r.warnings).get(id) : undefined);
    if (current) return { text: `Подключение «${shown}» сохранено${lifted}.${ext}`, entry };
    const to = task ? ` и выбрано для задачи «${taskTitle(task)}»` : '';
    return { text: `Подключение «${shown}» добавлено${to}.${ext}`, entry };
  }

  /** Итог проверки строкой: удача — время ответа, неудача — понятная причина и полный адрес
   * запроса (решение 169); вне LAN — куда ушёл запрос; за ним — слоты сервера модели (§3.2). */
  function testText(r: ModelTest, model: string): string {
    let text = r.ok ? `Подключение работает: ответ за ${r.ms ?? '?'} мс.` : testFailText(r, model);
    if (r.external && r.host) text += ` Запрос ушёл за пределы локальной сети: ${r.host}.`;
    return withSlots(text, r.total_slots);
  }

  /** Проверка подключения: сохранённого — по id (успех снимает паузу своего подключения), из окна —
   * входом окна. На паузе `vault_changed` — 409 без обращения: «был → стал» у подключения. */
  async function runTest(body: ModelTestBody): Promise<{ text: string; ok: boolean }> {
    const model = 'id' in body ? (entryOf(models ?? { list: [] }, body.id)?.model ?? '') : body.conn.model;
    try {
      const r = await testModel(body, target);
      if ('id' in body) await loadSettings();
      void loadCalls();
      return { text: testText(r, model), ok: r.ok };
    } catch (e) {
      if (expired(e)) return { text: '', ok: false };
      if (changeOf(e)) {
        await loadSettings();
        return { text: 'Адрес подключения изменён — подтвердите его (плашка паузы), проверка на новый адрес не идёт.', ok: false };
      }
      return { text: errorText(e), ok: false };
    }
  }

  async function testConn(m: ModelEntry) {
    connNotice = '';
    connError = '';
    busy = true;
    const r = await runTest({ id: m.id, task: testTaskOf(m) });
    busy = false;
    if (r.ok) connNotice = `«${m.name}»: ${r.text}`;
    else connError = `«${m.name}»: ${r.text}`;
  }

  // ---- «Удалить» (окно-подтверждение, необратимо: подключение придётся вводить заново) ----

  let removing = $state<ModelEntry | null>(null);

  async function removeConn() {
    const m = removing;
    if (!m) return;
    const had = pauseOf(pauses, m.id);
    let r: SettingsSaved;
    try {
      r = await patchModels(removePatch(m.id), target);
    } catch (e) {
      if (expired(e)) return;
      throw new Error(modelsFail(e));
    }
    apply(r);
    removing = null;
    connNotice = `Подключение «${m.name}» удалено${had ? ', пауза снята' : ''}.`;
    void loadUsage();
  }

  // ---- пауза исполнителя: «Подтвердить адрес» (окно-подтверждение, `confirm_url` = «стал») ----

  /** Паузы исполнителя — своя у каждого подключения. */
  let pauses = $derived(works ? pausesOf(works) : []);
  /** Паузы без подключения в списке — общим блоком. */
  let stray = $derived(models ? strayPauses(pauses, models) : []);
  let confirmOpen = $state(false);
  /** Подключение, чей новый адрес подтверждают. */
  let confirmConn = $state<ModelEntry | null>(null);
  let confirmWas = $state('');
  let confirmNow = $state('');

  function openConfirm(m: ModelEntry) {
    const p = pauseOf(pauses, m.id);
    if (!p) return;
    confirmConn = m;
    confirmWas = p.from ?? '';
    confirmNow = p.to ?? '';
    confirmOpen = true;
  }

  async function confirmAddress() {
    const m = confirmConn;
    if (!m) throw new Error('Подключения паузы нет в списке: добавьте подключение заново.');
    let r: SettingsSaved;
    try {
      r = await patchModels(confirmPatch(m, confirmNow), target);
    } catch (e) {
      if (expired(e)) return;
      const again = changeOf(e);
      if (again) {
        // адрес сменили ещё раз, пока окно было открыто: новые «был → стал», подтверждать — их
        confirmWas = again.was;
        confirmNow = again.now;
        void loadSettings();
        throw new Error(`Адрес снова изменился: был ${confirmWas} → стал ${confirmNow}. Проверьте новый адрес и подтвердите ещё раз.`);
      }
      throw new Error(modelsFail(e));
    }
    apply(r);
    confirmOpen = false;
    connNotice = `Адрес подтверждён: ${confirmNow}.${pauseOf(pausesOf(r.works), m.id) ? '' : ' Пауза снята.'}`;
  }

  // ---- задачи: модель у каждой (сразу, правило Д) ----

  /** Итог и ошибка строки задачи (выбор модели, «Проверить»). */
  let taskMsg = $state<Record<string, { text: string; ok: boolean }>>({});
  let taskBusy = $state<string | null>(null);

  /** Выбор модели задачи; отказ — выбор снова по сохранённому (DOM — явно: `value={…}` с тем же
   * значением узел не возвращает, i:01M95GH1FDEPNRRJ0X5QQGKANE). */
  async function assign(task: string, el: HTMLSelectElement) {
    const id = el.value || null;
    const prev = models?.for[task] ?? null;
    taskMsg = { ...taskMsg, [task]: { text: '', ok: true } };
    taskBusy = task;
    try {
      const r = await patchModels(assignPatch(task, id), target);
      apply(r);
      // модель справки выбрана — отказ выключателя «модель для справки не выбрана» больше не про
      // неё (рецензия T13д, Minor 4; прежде его снимал выбор модели на «Подключении агента»)
      if (task === PREPROCESS_TASK && id) preErrors = { ...preErrors, enabled: undefined };
      const m = id ? entryOf(models ?? { list: [] }, id) : null;
      const ext = extNote(id ? externalWarnings(r.warnings).get(id) : undefined);
      taskMsg = { ...taskMsg, [task]: { text: m ? `Модель задачи — «${m.name}».${ext}` : 'Модель задачи не выбрана.', ok: true } };
    } catch (e) {
      el.value = prev ?? '';
      if (expired(e)) return;
      taskMsg = { ...taskMsg, [task]: { text: modelsFail(e), ok: false } };
    } finally {
      taskBusy = null;
    }
  }

  /** «Проверить» у строки задачи: её модель с полосой слотов этой задачи. */
  async function testTask(task: string, m: ModelEntry) {
    taskMsg = { ...taskMsg, [task]: { text: '', ok: true } };
    taskBusy = task;
    const r = await runTest({ id: m.id, task });
    taskBusy = null;
    taskMsg = { ...taskMsg, [task]: r };
  }

  /** Действующий режим вида работ (с «Внутренних работ»): «модель», «агент — …», «выкл — …». */
  function modeLine(k: string): string {
    const eff = works?.effective[k];
    const mode = (eff?.mode ?? 'off') as WorksMode;
    return `Исполнитель: ${MODE_TITLE[mode]}${eff?.reason ? ` — ${reasonText(eff.reason)}` : ''}.`;
  }

  let worksHref = $derived(href({ name: 'works', user: target }));

  // ---- справка к запросу агента (M8.4 §2, M8.10 §17.5; блок с «Подключения агента») ----

  let pre = $state<PreprocessSettings | null>(null);
  /** Поля пределов (бюджет — в секундах). */
  let preForm = $state<PreprocessForm>(formOf(PRE_DEFAULTS));
  /** Ошибки по полям (проверка до отправки, 400/422 сервера). */
  let preErrors = $state<Partial<Record<PreprocessField, string>>>({});
  let preError = $state('');
  let preNotice = $state('');
  let preBusy = $state(false);

  /** Пределы набраны иначе, чем сохранены (или с ошибкой). */
  let preDirty = $derived.by(() => {
    if (!pre) return false;
    const r = numbersPatch(preForm, pre);
    return 'errors' in r || Object.keys(r.patch).length > 0;
  });
  /** Сохранённые пределы — умолчания сервера. */
  let preIsDefault = $derived(!!pre && (Object.keys(PRE_DEFAULTS) as PreprocessNumber[]).every((k) => pre![k] === PRE_DEFAULTS[k]));

  /** Настройки справки из ответа: `keepForm` — набранные, но не сохранённые пределы не
   * сбрасываются (выключатель и модели пределов не трогают). */
  function showPre(s: Pick<Saved, 'preprocess'>, keepForm = false) {
    const keep = keepForm && preDirty;
    pre = parsePreprocess(s.preprocess);
    if (pre && !keep) preForm = formOf(pre);
  }

  /** Отказ сервера → у поля (`preprocess.<поле>: …`, 400/422), иначе — ошибкой блока. */
  function preFail(e: unknown) {
    if (expired(e)) return;
    const f = e instanceof ApiError && (e.status === 400 || e.status === 422) ? fieldError(e.message) : null;
    if (f) preErrors = { ...preErrors, [f.field]: f.text };
    else preError = errorText(e);
  }

  /** Ошибку поля снимает правка поля. */
  function clearPreError(k: PreprocessField) {
    if (preErrors[k]) preErrors = { ...preErrors, [k]: undefined };
  }

  /** Выбор не принят: положения справки и прежний флажок — снова по сохранённой настройке.
   * `checked={…}` Svelte 5 идёт через кэширующий `set_checked`, и новый объект `pre` с тем же
   * значением DOM не возвращает (i:01M95GH1FDEPNRRJ0X5QQGKANE) — выставляем узлы явно. */
  function resetPreInputs() {
    if (!pre) return;
    const want = choiceOf(pre);
    const root = document.getElementById('models-preprocess');
    for (const el of root?.querySelectorAll<HTMLInputElement>('input[name="pre-choice"]') ?? []) {
      el.checked = el.value === want;
    }
    const box = root?.querySelector<HTMLInputElement>('input[name="pre-enabled"]');
    if (box) box.checked = pre.enabled;
  }

  /** Справка: три положения (§17.5; `server` — `null`, «как на сервере») и прежний флажок сервера
   * без признака (`on` | `off`) — один обработчик. */
  async function setPreChoice(c: PreChoice) {
    preError = '';
    preNotice = '';
    clearPreError('enabled');
    preBusy = true;
    try {
      const r = await patchPreprocess({ enabled: choicePatch(c) }, target);
      apply(r);
      preNotice = choiceNotice(c);
    } catch (e) {
      preFail(e);
      resetPreInputs();
    } finally {
      preBusy = false;
    }
  }

  async function savePreNumbers(e: SubmitEvent) {
    e.preventDefault();
    if (!pre) return;
    const r = numbersPatch(preForm, pre);
    if ('errors' in r) {
      preErrors = { ...preErrors, ...r.errors };
      await tick();
      document.querySelector<HTMLInputElement>('#models-preprocess .pre-form [aria-invalid="true"]')?.focus();
      return;
    }
    if (Object.keys(r.patch).length) await patchPreNumbers(r.patch, 'Пределы сохранены.');
  }

  async function resetPreNumbers() {
    await patchPreNumbers({ ...PRE_DEFAULTS }, 'Пределы — по умолчанию.');
  }

  /** Правка пределов: только переданные поля; ошибки — у полей. */
  async function patchPreNumbers(patch: Partial<Record<PreprocessNumber, number>>, done: string) {
    preError = '';
    preNotice = '';
    preErrors = { ...preErrors, budget_ms: undefined, max_steps: undefined, out_tokens: undefined, min_prompt_chars: undefined };
    preBusy = true;
    try {
      apply(await patchPreprocess(patch, target), false);
      preNotice = done;
    } catch (e) {
      preFail(e);
    } finally {
      preBusy = false;
    }
  }

  // ---- свой предел токенов (окно, решение 172) ----

  let limitOpen = $state(false);
  let limitNotice = $state('');

  async function limitSaved(l: WorksLimits | null) {
    limitOpen = false;
    limitNotice = l ? `Предел сохранён: ${limitsText(l)}.` : 'Личного предела нет — действует потолок сервера.';
    await Promise.all([loadSettings(), loadUsage()]);
  }

  /** Итог строки журнала: у справки к запросу (M8.4) — её итоги. */
  const callOutcome = (c: WorkCall) =>
    c.kind === PREPROCESS_KIND ? preprocessOutcomeText(c.outcome, c.preprocess?.reason, c.http_status) : outcomeText(c.outcome, c.http_status);
  /** Подключения вне локальной сети, назначенные задачам, и задачи, которым данные уходят сейчас
   * (пусто — уйдут, когда задача заработает: пауза, режим не «модель», справка выключена). */
  let externalUsed = $derived(
    (models?.list ?? [])
      .filter((m) => m.external && m.tasks.length)
      .map((m) => ({ m, live: liveTasks(m, works?.effective ?? {}, pre?.effective.on ? (pre.effective.conn ?? null) : null) })),
  );
  let externalLive = $derived(externalUsed.some((x) => x.live.length));
  /** Подключению вне сети задачи назначены, но ни одна не действует. */
  const IDLE_EXT = ' — сейчас не уходят: задачи не действуют (пауза, режим не «модель» или справка выключена)';
</script>

<section class="panel models-page" aria-labelledby="models-h">
  <h2 id="models-h">Локальные модели{#if target}: {targetName}{/if}</h2>
  {#if admin && users.length}
    <label class="row who">
      Пользователь
      <select value={target ?? me.user_id} onchange={pickUser} aria-label="Пользователь">
        {#each users as u (u.id)}
          <option value={u.id}>{u.name}{u.id === me.user_id ? ' (вы)' : ''}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if target}
    <p class="viewing" data-testid="models-viewing">
      Страница пользователя <b>{targetName}</b> глазами администратора: подключения, Vault, токены и журнал — его; правки
      записываются в аудит от имени администратора. <a href={href({ name: 'models' })}>Свои локальные модели</a>
    </p>
  {/if}
  <p class="muted small">
    Модели, которые работают с вашей памятью: справка к запросу агента, объяснения в «Предложениях» и саморефлексия
    памяти — пробные вопросы ночной проверки, кандидаты в Rules, уборка. У каждой задачи — своя модель из подключений
    ниже. Протокол — OpenAI-совместимый Chat Completions (OpenAI, Qwen, Kimi, DeepSeek, OpenRouter, Ollama, llama.cpp,
    vLLM, LM Studio) или Anthropic Messages; адрес API и ключ доступа — запись личного Vault.
  </p>
  {#if modelsOk === false}
    <p class="warn" role="note" data-testid="models-old-server">
      Сервер старее 0.0.35: локальных моделей на нём нет — обновите сервер до 0.0.35 или новее.
    </p>
  {/if}
  {#if error}<p class="error" role="alert">Не удалось загрузить: {error}</p>{/if}
  {#if externalUsed.length}
    <div class="alert ext" role="note" aria-label="Данные вне локальной сети" data-testid="models-external">
      <p class="alert-title">
        {externalLive ? 'Данные памяти уходят за пределы локальной сети' : 'Данные памяти уйдут за пределы локальной сети, когда задачи заработают'}
      </p>
      {#each externalUsed as { m, live } (m.id)}
        <p>
          «{m.name}» — {m.host || 'адрес подключения'}: {tasksText(m.tasks, models?.tasks ?? [])}{live.length ? '' : IDLE_EXT}
        </p>
      {/each}
      <p>
        Внутренним работам вне локальной сети уходит маскированный пакет (без Human, Vault и записей участников); справке к
        запросу — запрос агента и найденные записи.
      </p>
    </div>
  {/if}
</section>

{#if models && works}
  {@const ms = models}
  <section class="panel block" aria-labelledby="models-conn-h" bind:this={connBox}>
    <h2 id="models-conn-h">Подключения</h2>
    {#each stray as p, i (i)}
      <!-- подключения паузы нет в списке (пауза до переноса, удалено, гонка правок) — общим блоком:
           «Подтвердить адрес» не к чему, снимает её любая правка подключений или задач -->
      <div class="alert pause" role="note" aria-label="Исполнитель на паузе" data-testid="models-pause">
        <p class="alert-title">Исполнитель на паузе с {localTime(p.since)}: {PAUSE_TITLE[p.class] ?? p.class}</p>
        <p data-testid="models-pause-stray">{strayPauseText(p)}</p>
      </div>
    {/each}
    {#if ms.list.length}
      <ul class="conns" aria-label="Подключения">
        {#each ms.list as m (m.id)}
          {@const ext = externalHost(m)}
          {@const pause = pauseOf(pauses, m.id)}
          <li class="conn" data-model={m.id}>
            <div class="conn-head">
              <b class="conn-name">{m.name}</b>
              {#if ext}<span class="tag ext-tag" data-testid="model-external">вне локальной сети</span>{/if}
              {#if pause}<span class="tag pause-tag">на паузе</span>{/if}
            </div>
            <div class="small conn-sum" data-testid="model-summary">{connSummary(m)}</div>
            <div class="small" data-testid="model-tasks">Задачи: {tasksText(m.tasks, ms.tasks)}</div>
            {#if m.blocked}
              <p class="warn small" role="note" data-testid="model-blocked">
                Администратор запретил отправку на этот адрес: {blockedText(m.blocked)} Подключение сохранено, данные памяти модели
                не уходят; когда адрес разрешат, обращения пойдут сами.
              </p>
            {/if}
            {#if pause}
              <div class="alert pause" role="note" aria-label="Исполнитель на паузе" data-testid="models-pause">
                <p class="alert-title">Исполнитель на паузе с {localTime(pause.since)}: {PAUSE_TITLE[pause.class] ?? pause.class}</p>
                {#if pause.class === 'vault_changed'}
                  <p data-testid="models-pause-change">Был <code>{pause.from ?? '?'}</code> → стал <code>{pause.to ?? '?'}</code></p>
                {/if}
                <p>{pauseHint(pause.class)}</p>
                {#if pause.class === 'vault_changed'}
                  <button type="button" class="primary" onclick={() => openConfirm(m)}>Подтвердить адрес</button>
                {/if}
              </div>
            {/if}
            <div class="row actions">
              <button type="button" onclick={() => connDlg?.show(m)} aria-label="Изменить: {m.name}">Изменить</button>
              <button type="button" disabled={busy} onclick={() => testConn(m)} aria-label="Проверить: {m.name}">Проверить</button>
              <button type="button" class="danger" disabled={busy} onclick={() => (removing = m)} aria-label="Удалить: {m.name}">Удалить</button>
            </div>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted" data-testid="models-empty">Подключений пока нет — добавьте модель, затем выберите её у задач ниже.</p>
    {/if}
    <div class="row actions">
      <button type="button" class="primary" disabled={ms.list.length >= MODELS_MAX} onclick={() => connDlg?.show(null)}>Добавить подключение</button>
      {#if ms.list.length >= MODELS_MAX}<span class="muted small">Не больше {MODELS_MAX} подключений — удалите ненужное.</span>{/if}
    </div>
    <Notice text={connNotice} />
    {#if connError}<p class="error" role="alert">{connError}</p>{/if}
  </section>

  <section class="panel block" aria-labelledby="models-tasks-h">
    <h2 id="models-tasks-h">Задачи</h2>
    <p class="muted small">
      Модель для каждой задачи — из подключений выше; «не выбрана» — задача без модели. Кто делает работы (выкл, агент,
      модель) — на странице <a href={worksHref}>Внутренние работы</a>.
    </p>
    {#snippet taskRow(t: ModelTask)}
      {@const chosen = modelFor(ms, t.key)}
      {@const msg = taskMsg[t.key]}
      <div class="task" data-task={t.key}>
        <div class="row task-row">
          <label class="task-label">
            <span class="task-title">{t.title}</span>
            <select
              aria-label={t.title}
              value={chosen?.id ?? ''}
              disabled={taskBusy === t.key}
              onchange={(e) => assign(t.key, e.currentTarget)}
              data-testid="models-for-{t.key}"
            >
              <option value="">не выбрана</option>
              {#each ms.list as m (m.id)}<option value={m.id}>{m.name}</option>{/each}
            </select>
          </label>
          {#if chosen}
            <button type="button" disabled={taskBusy === t.key} onclick={() => testTask(t.key, chosen)} aria-label="Проверить: {t.title}">
              Проверить
            </button>
          {:else}
            <button type="button" onclick={() => connDlg?.show(null, t.key)} disabled={ms.list.length >= MODELS_MAX} aria-label="Добавить подключение: {t.title}">
              Добавить подключение
            </button>
          {/if}
        </div>
        {#if isWorkTask(t.key)}
          <p class="small muted" data-testid="models-mode-{t.key}">
            {modeLine(t.key)} <a href={worksHref}>Режим — на «Внутренних работах»</a>
          </p>
        {/if}
        {#if msg?.text}
          {#if msg.ok}<p class="small notice" role="status">{msg.text}</p>{:else}<p class="error small" role="alert">{msg.text}</p>{/if}
        {/if}
        {#if t.key === PREPROCESS_TASK && pre}
          {@const p = pre}
          {@const noConn = !chosen}
          {@const choice = choiceOf(p)}
          {@const ext = externalHost(chosen)}
          <div class="pre" id="models-preprocess" data-testid="models-preprocess">
            <p class="muted small">
              До того как запрос уйдёт агенту, модель справки сама ищет в памяти нужное — несколько шагов «где искать → поиск →
              чтение» — и кладёт в начало его хода короткую справку из дословных выдержек записей. Агент сразу видит нужные
              факты и тратит меньше своих ходов и платных токенов на поиск по памяти.
            </p>
            <p class="muted small">
              Цена — задержка: агент начинает отвечать позже, но не дольше бюджета времени ниже. Модель недоступна или не
              уложилась — агент получает обычные подсказки к запросу, работа не страдает. Токены модели считаются в пределах
              «Токенов моделей» ниже.
            </p>
            <p class="muted small">
              Нужен клиент <code>zam</code> 0.0.25 или новее. Хуку запроса (UserPromptSubmit) нужен срок 330 с:
              <code>zam</code> 0.0.33 и новее поднимает его в файлах агента сам при старте сессии (действует со следующей сессии
              агента; копия прежнего текста — в <code>.zeroaimemory/cache/backups/</code> проекта, вне git, у Kimi Code —
              <code>config.toml.bak-zam</code> или, если она уже есть, <code>config.toml.bak-zam-&lt;метка&gt;</code>; поднятые
              <code>.claude/settings.json</code> и <code>.codex/hooks.json</code> закоммитьте — новые сроки получат все участники
              проекта); с клиентом 0.0.25–0.0.32 выполните <code>zam init</code> в проектах заново — он запишет 330 с (сроки хуков
              он берёт у этого сервера). Со старым сроком агент перестанет ждать справку раньше бюджета.
            </p>
            <p class="pre-state" class:on={p.effective.on} role="status" data-testid="pre-effective">
              {effectiveText(p, hooksPrompt, entryOf(ms, p.effective.conn)?.name ?? null)}
            </p>
            {#if ext}
              <div class="warn small pre-ext" role="note" data-testid="pre-external">
                <b>Модель справки вне локальной сети: {ext}.</b> Текст вашей памяти — запрос агенту и найденные записи — уходит
                этому поставщику при каждом обработанном запросе.
              </div>
            {/if}
            {#if hasChoices(p, preServerOk)}
              <fieldset class="pre-field pre-choice" aria-describedby="pre-now">
                <legend>Справка локальной модели <code class="muted small">preprocess.enabled</code></legend>
                {#each PRE_CHOICES as c (c.value)}
                  <label class="opt">
                    <input
                      type="radio"
                      name="pre-choice"
                      value={c.value}
                      checked={choice === c.value}
                      disabled={preBusy || (c.value === 'on' && noConn && choice !== 'on')}
                      aria-describedby={c.value === 'on' && preErrors.enabled ? 'pre-enabled-err' : c.value === 'on' && noConn ? 'pre-enabled-note' : undefined}
                      onchange={() => setPreChoice(c.value)}
                    />
                    <span>{c.title}</span>
                  </label>
                {/each}
                <p class="small" id="pre-now" data-testid="pre-now">{nowText(p)}</p>
                {#if noConn && choice !== 'on'}
                  <p class="muted small" id="pre-enabled-note">«Включена» — после выбора модели справки (выше).</p>
                {/if}
                {#if preErrors.enabled}<p class="error field-error" id="pre-enabled-err" role="alert">{preErrors.enabled}</p>{/if}
              </fieldset>
            {:else}
              <div class="pre-field">
                <label class="opt">
                  <input
                    type="checkbox"
                    name="pre-enabled"
                    checked={p.enabled}
                    disabled={preBusy || (!p.enabled && noConn)}
                    aria-invalid={preErrors.enabled ? 'true' : undefined}
                    aria-describedby={preErrors.enabled ? 'pre-enabled-err' : noConn && !p.enabled ? 'pre-enabled-note' : undefined}
                    onchange={(e) => setPreChoice(e.currentTarget.checked ? 'on' : 'off')}
                  />
                  <span>Включить справку локальной модели <code class="muted small">preprocess.enabled</code></span>
                </label>
                {#if noConn && !p.enabled}
                  <p class="muted small" id="pre-enabled-note">Сначала выберите модель справки (выше).</p>
                {/if}
                {#if preErrors.enabled}<p class="error field-error" id="pre-enabled-err" role="alert">{preErrors.enabled}</p>{/if}
              </div>
            {/if}

            <form class="pre-form" onsubmit={savePreNumbers} novalidate aria-label="Пределы препроцессинга">
              <div class="pre-field">
                <label>
                  Бюджет времени, секунд
                  <input
                    id="pre-budget"
                    type="number"
                    min={BUDGET_S_RANGE[0]}
                    max={BUDGET_S_RANGE[1]}
                    step="any"
                    inputmode="decimal"
                    bind:value={preForm.budget_s}
                    aria-invalid={preErrors.budget_ms ? 'true' : undefined}
                    aria-describedby={preErrors.budget_ms ? 'pre-budget-err pre-budget-hint' : 'pre-budget-hint'}
                    oninput={() => clearPreError('budget_ms')}
                  />
                  <code class="muted small">preprocess.budget_ms</code>
                </label>
                {#if preErrors.budget_ms}<p class="error field-error" id="pre-budget-err" role="alert">{preErrors.budget_ms}</p>{/if}
                <p class="muted small" id="pre-budget-hint">
                  {BUDGET_S_RANGE[0]}–{BUDGET_S_RANGE[1]} с, по умолчанию {msToSeconds(PRE_DEFAULTS.budget_ms)}: дольше агент
                  справку не ждёт — не уложилась модель, и агент получает обычные подсказки.
                </p>
              </div>
              <div class="pre-field">
                <label>
                  Шагов поиска
                  <input
                    id="pre-steps"
                    type="number"
                    min={PRE_RANGES.max_steps[0]}
                    max={PRE_RANGES.max_steps[1]}
                    step="1"
                    bind:value={preForm.max_steps}
                    aria-invalid={preErrors.max_steps ? 'true' : undefined}
                    aria-describedby={preErrors.max_steps ? 'pre-steps-err pre-steps-hint' : 'pre-steps-hint'}
                    oninput={() => clearPreError('max_steps')}
                  />
                  <code class="muted small">preprocess.max_steps</code>
                </label>
                {#if preErrors.max_steps}<p class="error field-error" id="pre-steps-err" role="alert">{preErrors.max_steps}</p>{/if}
                <p class="muted small" id="pre-steps-hint">
                  {PRE_RANGES.max_steps[0]}–{PRE_RANGES.max_steps[1]}, по умолчанию {PRE_DEFAULTS.max_steps}: обращений к модели на
                  запрос, последнее — выбор выдержек. Больше шагов — точнее, но дольше.
                </p>
              </div>
              <div class="pre-field">
                <label>
                  Размер справки, токенов
                  <input
                    id="pre-tokens"
                    type="number"
                    min={PRE_RANGES.out_tokens[0]}
                    max={PRE_RANGES.out_tokens[1]}
                    step="1"
                    bind:value={preForm.out_tokens}
                    aria-invalid={preErrors.out_tokens ? 'true' : undefined}
                    aria-describedby={preErrors.out_tokens ? 'pre-tokens-err pre-tokens-hint' : 'pre-tokens-hint'}
                    oninput={() => clearPreError('out_tokens')}
                  />
                  <code class="muted small">preprocess.out_tokens</code>
                </label>
                {#if preErrors.out_tokens}<p class="error field-error" id="pre-tokens-err" role="alert">{preErrors.out_tokens}</p>{/if}
                <p class="muted small" id="pre-tokens-hint">
                  {PRE_RANGES.out_tokens[0]}–{PRE_RANGES.out_tokens[1]}, по умолчанию {PRE_DEFAULTS.out_tokens}: сколько выдержек
                  помещается в начало хода агента.
                </p>
              </div>
              <div class="pre-field">
                <label>
                  Не обрабатывать запросы короче, символов
                  <input
                    id="pre-chars"
                    type="number"
                    min={PRE_RANGES.min_prompt_chars[0]}
                    max={PRE_RANGES.min_prompt_chars[1]}
                    step="1"
                    bind:value={preForm.min_prompt_chars}
                    aria-invalid={preErrors.min_prompt_chars ? 'true' : undefined}
                    aria-describedby={preErrors.min_prompt_chars ? 'pre-chars-err pre-chars-hint' : 'pre-chars-hint'}
                    oninput={() => clearPreError('min_prompt_chars')}
                  />
                  <code class="muted small">preprocess.min_prompt_chars</code>
                </label>
                {#if preErrors.min_prompt_chars}<p class="error field-error" id="pre-chars-err" role="alert">{preErrors.min_prompt_chars}</p>{/if}
                <p class="muted small" id="pre-chars-hint">
                  {PRE_RANGES.min_prompt_chars[0]}–{PRE_RANGES.min_prompt_chars[1]}, по умолчанию {PRE_DEFAULTS.min_prompt_chars}:
                  «да», «продолжай» и другие короткие ответы уходят агенту сразу; 0 — обрабатывать все.
                </p>
              </div>
              <div class="row">
                <button type="submit" disabled={preBusy || !preDirty}>Сохранить</button>
                <button type="button" disabled={preBusy || preIsDefault} onclick={resetPreNumbers}>По умолчанию ({defaultsText()})</button>
              </div>
            </form>
            <p class="small notice" role="status" data-testid="pre-notice">{preNotice}</p>
            {#if preError}<p class="error" role="alert">{preError}</p>{/if}
          </div>
        {/if}
      </div>
    {/snippet}
    {#each taskGroups(ms.tasks) as g, gi (gi)}
      {#if g.title}
        <div class="group titled" role="group" aria-labelledby="models-group-{gi}">
          <h3 id="models-group-{gi}">{g.title}</h3>
          {#each g.tasks as t (t.key)}{@render taskRow(t)}{/each}
        </div>
      {:else}
        <div class="group">
          {#each g.tasks as t (t.key)}{@render taskRow(t)}{/each}
        </div>
      {/if}
    {/each}
  </section>
{:else if loaded && !error && modelsOk !== false}
  <p class="muted">Сервер не прислал подключения моделей.</p>
{/if}

{#if usage && works}
  {@const u = usage}
  <section class="panel block" aria-labelledby="models-tokens-h">
    <h2 id="models-tokens-h">Токены моделей</h2>
    <dl class="facts">
      <div>
        <dt>Сутки (UTC)</dt>
        <dd data-testid="works-day">{usageText(u.day.tokens, u.day.limit)}</dd>
        {#if u.day.limit > 0}<meter min="0" max={u.day.limit} value={u.day.tokens} aria-label="Токены суток"></meter>{/if}
      </div>
      <div>
        <dt>Месяц (UTC)</dt>
        <dd data-testid="works-month">{usageText(u.month.tokens, u.month.limit)}</dd>
        {#if u.month.limit > 0}<meter min="0" max={u.month.limit} value={u.month.tokens} aria-label="Токены месяца"></meter>{/if}
      </div>
    </dl>
    <p class="muted small">
      Вход и выход всех моделей пользователя по журналу вызовов — общий предел на все подключения и задачи. Потолок сервера —
      {num(u.ceiling.daily)} в сутки и {num(u.ceiling.monthly)} в месяц (настройка администратора сервера); не помещается —
      запрос не отправляется до следующих суток.
    </p>
    <div class="row limit">
      <span data-testid="works-limit">{target ? 'Предел пользователя' : 'Мой предел'}: {limitsText(works.limits)}</span>
      <button type="button" onclick={() => (limitOpen = true)}>Изменить предел</button>
    </div>
    <Notice text={limitNotice} />
  </section>
  <WorksLimitDialog
    open={limitOpen}
    user={target}
    who={targetName}
    limits={works.limits ?? null}
    ceiling={u.ceiling}
    onsaved={limitSaved}
    onclose={() => (limitOpen = false)}
    {onexpired}
  />
{/if}

{#if loaded && modelsOk !== false}
  <details class="panel block calls-journal" aria-labelledby="models-calls-h" data-testid="models-calls">
    <summary><h2 id="models-calls-h">Журнал вызовов ({calls.length})</h2></summary>
    <p class="muted small">
      Обращения к моделям — время, задача, модель, токены, итог; текста пакета и ответа в журнале нет. У справки к запросу
      агента — начало запроса (80 символов), шаги поиска, найдено и выбрано источников, время; не уложилась в срок или
      ошибка модели — агент получил обычные подсказки. Хранится 180 суток.
    </p>
    <label class="row">
      За
      <select bind:value={days} onchange={loadCalls} aria-label="Период журнала">
        <option value={1}>сутки</option>
        <option value={7}>7 суток</option>
        <option value={30}>30 суток</option>
        <option value={180}>180 суток</option>
      </select>
    </label>
    {#if callsError}<p class="error" role="alert">{callsError}</p>{/if}
    {#if !calls.length}
      <p class="muted">Обращений не было.</p>
    {:else if phone}
      <ul class="cards" aria-label="Журнал вызовов">
        {#each calls as c, i (i)}
          <li class="card" data-call={c.kind}>
            <div class="card-head"><b>{KIND_SHORT[c.kind] ?? c.kind}</b> <span>{callOutcome(c)}</span></div>
            {#if c.preprocess}<div class="small pre-sum" data-testid="call-preprocess">{preprocessSummaryText(c.preprocess)}</div>{/if}
            <div class="small" data-testid="call-model">
              {localTime(c.ts)} · {c.model_name ? `«${c.model_name}» (${c.model})` : c.model} · {c.host}{c.external ? ' · вне LAN' : ''}
            </div>
            <div class="small">токены {callTokensText(c)} · {callDurationText(c.ms)}{c.items != null && !c.preprocess ? ` · записей ${c.items}` : ''}</div>
            {#if c.json_error}<div class="small json-error" data-testid="call-json-error">ответ не JSON: {jsonFaultText(c.json_error)}</div>{/if}
          </li>
        {/each}
      </ul>
    {:else}
      <div class="table-wrap">
        <table aria-label="Журнал вызовов">
          <thead><tr><th>Время</th><th>Задача</th><th>Модель</th><th>Хост</th><th>Токены</th><th>мс</th><th>Итог</th></tr></thead>
          <tbody>
            {#each calls as c, i (i)}
              <tr data-call={c.kind}>
                <td class="nowrap">{localTime(c.ts)}</td>
                <td>
                  {KIND_SHORT[c.kind] ?? c.kind}{c.items != null && !c.preprocess ? ` · ${c.items}` : ''}
                  {#if c.preprocess}<div class="small muted pre-sum" data-testid="call-preprocess">{preprocessSummaryText(c.preprocess)}</div>{/if}
                </td>
                <!-- имя подключения (M8.10 §17.6г п. 6); подключения уже нет — только модель -->
                <td data-testid="call-model">
                  {#if c.model_name}<b>{c.model_name}</b><div class="small muted">{c.model}</div>{:else}{c.model}{/if}
                </td>
                <td>{c.host}{#if c.external}<span class="tag ext-tag">вне LAN</span>{/if}</td>
                <td class="num">{callTokensText(c)}</td>
                <td class="num" data-testid="call-ms" title={c.ms == null ? CALL_NO_MS_HINT : undefined}>{callMsText(c.ms)}</td>
                <td>
                  {callOutcome(c)}
                  {#if c.json_error}<div class="small json-error" data-testid="call-json-error">ответ не JSON: {jsonFaultText(c.json_error)}</div>{/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </details>
{/if}

<ModelConnDialog
  bind:this={connDlg}
  list={models?.list ?? []}
  {vault}
  {vaultLocked}
  user={target ?? me.user_id}
  whose={target ? `личного Vault пользователя ${targetName}` : 'вашего личного Vault'}
  idPrefix="models"
  save={saveConn}
  test={runTest}
  reloadVault={loadVault}
  onsaved={(t) => (connNotice = t)}
  {onexpired}
/>

<!-- «Удалить» — опасное подтверждение: фокус на «Отмена», Enter не удаляет -->
<FormDialog
  open={removing !== null}
  confirm
  danger
  title={removing ? `Удалить подключение «${removing.name}»?` : ''}
  description={removing ? removeText(removing, models?.tasks ?? []) : ''}
  submit="Удалить"
  refocus={() => connBox?.querySelector('[role="status"]')}
  onsubmit={removeConn}
  onclose={() => (removing = null)}
/>

<!-- фокус по умолчанию — на «Отмена» (`cautious`): Enter не отправляет ключ и данные на новый адрес
     без сверки «был / стал» -->
<FormDialog
  open={confirmOpen}
  confirm
  cautious
  title="Подтвердить новый адрес подключения?"
  description="После подтверждения сервер будет отправлять данные памяти и ключ на новый адрес. Если адрес меняли не вы — отмените и верните прежний адрес в записи Vault."
  submit="Подтвердить адрес"
  refocus={() => connBox?.querySelector('[role="status"]')}
  onsubmit={confirmAddress}
  onclose={() => (confirmOpen = false)}
>
  <!-- адреса — моноширинно, каждый своей строкой: сверка «был / стал» — последний рубеж против подмены -->
  <dl class="addr-change" data-testid="models-confirm-change">
    <dt>Был</dt>
    <dd><code data-testid="models-confirm-was">{confirmWas}</code></dd>
    <dt>Стал</dt>
    <dd><code data-testid="models-confirm-now">{confirmNow}</code></dd>
  </dl>
</FormDialog>

<style>
  .block {
    margin-top: 16px;
  }
  .calls-journal summary {
    cursor: pointer;
  }
  .calls-journal summary h2 {
    display: inline;
  }
  .calls-journal[open] summary {
    margin-bottom: 8px;
  }
  .small {
    font-size: 13px;
  }
  h3 {
    margin: 0 0 4px;
    font-size: 14px;
    font-weight: 600;
  }
  .who {
    margin: 4px 0 8px;
  }
  /* страница чужого пользователя (администратор): чья она — заметно, ссылка на свою */
  .viewing {
    margin: 8px 0;
    padding: 8px 10px;
    border-left: 4px solid var(--accent);
    border-radius: 4px;
    background: var(--selected);
    overflow-wrap: anywhere;
  }
  .alert {
    margin: 12px 0 0;
    padding: 10px 12px;
    border: 1px solid var(--callout-warning);
    border-left-width: 4px;
    border-radius: 6px;
    background: var(--warn-bg);
    color: var(--warn-text);
    overflow-wrap: anywhere;
  }
  .alert p {
    margin: 4px 0;
  }
  .alert-title {
    font-weight: 600;
  }
  .alert.pause {
    border-color: var(--danger);
  }
  .conns {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: grid;
    gap: 8px;
  }
  .conn {
    display: grid;
    gap: 4px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .conn-head {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 8px;
    align-items: center;
  }
  .conn .warn {
    margin: 0;
  }
  .actions {
    margin: 8px 0 4px;
  }
  .group {
    display: grid;
    gap: 10px;
    margin: 12px 0 0;
  }
  /* «Саморефлексия памяти» — три строки под общим заголовком, рамкой */
  .group.titled {
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .task {
    display: grid;
    gap: 4px;
    min-width: 0;
  }
  .task p {
    margin: 0;
  }
  .task-row {
    gap: 8px 12px;
    align-items: center;
  }
  .task-label {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: center;
    min-width: 0;
  }
  .task-title {
    font-weight: 600;
  }
  .task-label select {
    max-width: 100%;
  }
  /* телефон: подпись задачи — над выбором */
  @media (max-width: 719px) {
    .task-label {
      flex-direction: column;
      align-items: flex-start;
    }
  }
  .notice:empty {
    margin: 0;
  }
  /* справка к запросу агента (M8.4): поля — с подсказкой под полем */
  .pre {
    display: grid;
    gap: 8px;
    margin: 4px 0 0;
    padding: 8px 0 0 12px;
    border-left: 3px solid var(--border);
    min-width: 0;
  }
  .pre p {
    margin: 0;
  }
  .pre-state {
    padding: 6px 10px;
    border-left: 4px solid var(--border);
    border-radius: 4px;
    background: var(--hover);
    overflow-wrap: anywhere;
  }
  .pre-state.on {
    border-left-color: var(--accent);
  }
  .pre-ext {
    overflow-wrap: anywhere;
  }
  .pre-field {
    display: grid;
    gap: 2px;
    min-width: 0;
  }
  fieldset.pre-field {
    gap: 6px;
    margin: 0;
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  legend {
    padding: 0 4px;
    font-weight: 600;
  }
  .pre-field label {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  /* подпись выключателя переносится рядом с ним, а не под него (телефон) */
  .pre-field .opt {
    flex-wrap: nowrap;
    align-items: flex-start;
  }
  .pre-field .opt input {
    margin: 3px 0 0;
    flex: none;
  }
  .pre-form {
    display: grid;
    gap: 10px;
  }
  .pre-form input[type='number'] {
    width: 8em;
  }
  .field-error {
    margin: 0;
  }
  .addr-change {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 12px;
    margin: 0;
  }
  .addr-change dt {
    color: var(--muted);
  }
  .addr-change dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .limit {
    justify-content: space-between;
    margin-top: 8px;
    overflow-wrap: anywhere;
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 12px 24px;
    margin: 0 0 4px;
  }
  .facts dt {
    font-size: 12px;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .facts dd {
    margin: 2px 0 0;
    overflow-wrap: anywhere;
  }
  .facts meter {
    width: 100%;
  }
  .nowrap {
    white-space: nowrap;
  }
  .num {
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .json-error {
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  /* сводка справки: начало запроса до 80 символов — переносится, столбец не раздувает */
  .pre-sum {
    min-width: 200px;
    max-width: 420px;
    overflow-wrap: anywhere;
  }
  .card .pre-sum {
    min-width: 0;
    max-width: none;
  }
  .tag {
    font-size: 11px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
  }
  td .tag {
    margin-left: 6px;
  }
  .ext-tag {
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .pause-tag {
    background: var(--danger);
    color: var(--bg, #fff);
  }
  .cards {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: grid;
    gap: 8px;
  }
  .card {
    display: grid;
    gap: 4px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    overflow-wrap: anywhere;
  }
  .card-head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0 8px;
  }
  .card-head > * {
    overflow-wrap: break-word;
  }
  td {
    vertical-align: top;
  }
</style>
