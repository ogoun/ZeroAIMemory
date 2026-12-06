<script lang="ts">
  // «Внутренние работы» (#/works; M7.3, спецификация §6.9 п. 1, §6.1–§6.3; ленивый чанк): режим
  // исполнителя — общий и по видам (выкл / агент / модель, с пояснением; меняется сразу, правило
  // Д §6.14); паузы исполнителя (своя у каждого подключения, M8.10) — причина и подключение строкой
  // на паузу, снимают их на «Локальных моделях»; ночь — время в поясе сервера
  // и местное, окно, итог последней ночи по видам и выключатель ночной проверки (неактивен с
  // причиной, если сервер её не проводит — `usage.check`); очередь работ и «Запустить сейчас»
  // (окно-подтверждение; у модели — опрос очереди, пока работа идёт). Таблицы — `.table-wrap`, на
  // телефоне — карточки (§5.1).
  // M7.4 (§7.7 п. 2): у администратора — блок «Все пользователи» (сводка `GET /admin/works`,
  // `WorksAdmin.svelte`); имя пользователя ведёт на его вид страницы (`#/works?user=<id>`): та же
  // страница по его настройкам (`/admin/users/{id}/settings`) и очереди, правки — от имени
  // администратора (аудит). Точку паузы в шапке ставит только своя страница. Смену пользователя
  // страница не переживает — оболочка монтирует её заново (`{#key}`).
  // M8.10 (§17.6г п. 7): подключения моделей, модель у каждой задачи, токены и журнал вызовов — на
  // вкладке «Локальные модели» (`LocalModels.svelte`). Режим «модель» — у вида с моделью его задачи
  // (общий — если модель есть хоть у одного вида; вид без модели сервер назовёт в отказе 422);
  // режим «модель» у вида без модели — строка «Модель для задачи не выбрана» со ссылкой на вкладку;
  // пауза — плашкой со ссылкой туда же («Подтвердить адрес» — у её подключения на вкладке).
  import { onMount } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import Notice from '../components/Notice.svelte';
  import WorksAdmin from '../components/WorksAdmin.svelte';
  import WorkDetails from '../components/WorkDetails.svelte';
  import { ApiError, errorText, isAdminSession, type Me, type User } from '../lib/api';
  import { attention } from '../lib/attention.svelte';
  import { entryOf, modeErrorText, modelFor, parseModels, type ModelsSettings } from '../lib/localModels';
  import { href } from '../lib/router';
  import { spaceLabel } from '../lib/spaceNames';
  import { localTime } from '../lib/time';
  import { viewport } from '../lib/viewport.svelte';
  import {
    listWorks,
    patchWorks,
    runWorks,
    worksRunState,
    worksSettings,
    worksUsage,
    type SettingsSaved,
    type Work,
    type WorksList,
    type WorksPatch,
    type WorksSettings,
    type WorksUsage,
  } from '../lib/worksApi';
  import {
    KIND_TITLE,
    MODE_NOTE,
    MODE_TITLE,
    ORIGIN_TEXT,
    PAUSE_TITLE,
    pausesOf,
    RUN_KINDS,
    STATE_TEXT,
    WORKS_MODES,
    WORK_KINDS,
    KIND_SHORT,
    checkOffText,
    nightText,
    outcomeText,
    protocolOf,
    reasonText,
    workResultText,
    type WorkKind,
    type WorksMode,
  } from '../lib/worksText';
  import { badJsonHint, runOutcomeText } from '../lib/worksOutcome';

  let {
    me,
    users = [],
    user = null,
    onexpired,
  }: {
    me: Me;
    /** Пользователи сервера (администратор): имя пользователя страницы. */
    users?: User[];
    /** Пользователь страницы из адреса (`?user=`); `null` — свой. */
    user?: string | null;
    onexpired: () => void;
  } = $props();

  let admin = $derived(isAdminSession(me));
  /** Чужой пользователь страницы — только у администратора (сервер чужое иначе не отдаст: 403). */
  let target = $derived<string | null>(admin && user && user !== me.user_id ? user : null);
  let targetName = $derived(target ? (users.find((u) => u.id === target)?.name ?? target) : '');

  let settings = $state<WorksSettings | null>(null);
  /** Подключения и модели задач (M8.10 §17.6г): у вида — модель его задачи. */
  let models = $state<ModelsSettings | null>(null);
  let usage = $state<WorksUsage | null>(null);
  let list = $state<WorksList | null>(null);
  let error = $state('');
  /** Итог действия страницы и его ошибка (строка у кнопок, правило Д). */
  let modeNotice = $state('');
  let modeError = $state('');
  let runNotice = $state('');
  let busy = $state(false);
  /** Время ответа: «у вас 04:30» — от него. */
  let now = $state(Date.now());

  let phone = $derived(viewport.current === 'phone');

  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  /** Ответ настроек — на страницу; точка паузы в шапке — по своему исполнителю: чужая страница её
   * не трогает. */
  function apply(s: SettingsSaved) {
    settings = s.works;
    models = parseModels(s.models);
    if (!target) attention.pause = pausesOf(s.works)[0]?.class ?? null;
  }

  async function loadSettings() {
    apply(await worksSettings(target));
  }

  async function loadQueue() {
    const [l, u] = await Promise.all([listWorks(30, target), worksUsage(target)]);
    list = l;
    usage = u;
    now = Date.now();
  }

  async function load() {
    error = '';
    try {
      await Promise.all([loadSettings(), loadQueue()]);
    } catch (e) {
      if (expired(e)) return;
      error = errorText(e);
    }
    plan();
  }

  // ---- опрос очереди, пока работа модели идёт (ручной запуск) ----
  let timer: ReturnType<typeof setTimeout> | undefined;
  let alive = true;
  const POLL_MS = 3000;
  /** После ручного запуска модели — опрос ещё минуту: работа появляется в очереди не сразу (её
   * ставит учтённый запуск сервера после ответа 202). */
  const AFTER_RUN_MS = 60_000;
  let pollUntil = 0;
  /** Ручной запуск модели, итог которого ещё не показан (M7.7). */
  let pendingRun: { run: string; kind: WorkKind } | null = null;
  const working = () =>
    !!pendingRun ||
    Date.now() < pollUntil ||
    !!list?.works.some((w) => w.state === 'running' || (w.state === 'queued' && w.mode === 'model'));
  function plan() {
    clearTimeout(timer);
    timer = undefined;
    if (alive && working() && !document.hidden) {
      timer = setTimeout(async () => {
        try {
          await Promise.all([loadQueue(), checkRun()]);
        } catch (e) {
          if (expired(e)) return;
        }
        plan();
      }, POLL_MS);
    }
  }

  onMount(() => {
    void load();
    const onvis = () => {
      if (!document.hidden) plan();
    };
    document.addEventListener('visibilitychange', onvis);
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onvis);
    };
  });

  /** Правка настроек: ответ — все настройки. */
  async function save(patch: WorksPatch) {
    const r = await patchWorks(patch, target);
    apply(r);
    return r;
  }

  // ---- режим (правило Д: сразу) ----

  /** Выбор не принят (например, 422: режим «модель» у вида без модели его задачи, §17.6г п. 3):
   * переключатели, списки видов и выключатель ночи — снова по сохранённым настройкам. `checked={…}`
   * и `value={…}` с тем же значением узел не возвращают (i:01M95GH1FDEPNRRJ0X5QQGKANE) — узлы
   * выставляются явно. */
  function resetInputs() {
    const s = settings;
    if (!s) return;
    for (const el of document.querySelectorAll<HTMLInputElement>('input[name="works-mode"]')) el.checked = el.value === s.mode;
    for (const el of document.querySelectorAll<HTMLSelectElement>('select[data-kind]')) el.value = s.kinds[el.dataset.kind as WorkKind] ?? '';
    const box = document.querySelector<HTMLInputElement>('input[name="works-check"]');
    if (box) box.checked = s.check === 'on';
  }

  /** Отказ смены режима текстом для человека: без модели задачи — какие задачи и где выбрать. */
  const modeFail = (e: unknown) =>
    (e instanceof ApiError && e.status === 422 ? modeErrorText(e.message, models?.tasks ?? []) : null) ?? errorText(e);

  async function setMode(m: WorksMode) {
    modeNotice = '';
    modeError = '';
    busy = true;
    try {
      await save({ mode: m });
      modeNotice = `Общий режим: ${MODE_TITLE[m]}.`;
      await loadQueue();
    } catch (e) {
      resetInputs();
      if (expired(e)) return;
      modeError = modeFail(e);
    } finally {
      busy = false;
    }
  }

  async function setKind(k: WorkKind, v: string) {
    modeNotice = '';
    modeError = '';
    busy = true;
    try {
      await save({ kinds: { [k]: v === '' ? null : (v as WorksMode) } });
      modeNotice = v === '' ? `${KIND_TITLE[k]}: как общий режим.` : `${KIND_TITLE[k]}: ${MODE_TITLE[v as WorksMode]}.`;
      await loadQueue();
    } catch (e) {
      resetInputs();
      if (expired(e)) return;
      modeError = modeFail(e);
    } finally {
      busy = false;
    }
  }

  /** Итог выключателя ночной проверки — у него же (раздел «Ночь»). */
  let nightNotice = $state('');
  let nightError = $state('');

  async function setCheck(on: boolean) {
    nightNotice = '';
    nightError = '';
    try {
      await save({ check: on ? 'on' : 'off' });
      const whose = target ? `памяти пользователя ${targetName}` : 'вашей памяти';
      nightNotice = on ? `Ночная проверка ${whose} включена.` : `Ночная проверка ${whose} выключена (ручной прогон — на странице «Проверка памяти»).`;
    } catch (e) {
      if (expired(e)) return;
      nightError = errorText(e);
      resetInputs();
    }
  }

  // ---- «Запустить сейчас» (окно-подтверждение) ----

  let runKind = $state<WorkKind | null>(null);
  let effective = $derived(settings?.effective ?? list?.modes ?? {});
  const modeOf = (k: WorkKind) => effective[k]?.mode ?? 'off';

  async function startRun() {
    const k = runKind;
    if (!k) return;
    runNotice = '';
    let r;
    try {
      r = await runWorks(k, target);
    } catch (e) {
      if (expired(e)) return;
      throw new Error(errorText(e));
    }
    runKind = null;
    if (r.mode === 'model') {
      pollUntil = Date.now() + AFTER_RUN_MS;
      // итог — у кнопки, когда запуск кончится (опрос состояния запуска вместе с очередью, M7.7)
      if (r.run) pendingRun = { run: r.run, kind: k };
    }
    runNotice = runOutcomeText(KIND_TITLE[k], r.mode === 'model' ? { mode: 'model', state: 'running' } : { ...r, mode: 'agent' });
    await loadQueue();
    plan();
  }

  /** Состояние запуска модели: кончился — итог у кнопки вместо «идёт»; запуска нет (404: сервер
   * перезапускался) — «итог неизвестен». */
  async function checkRun() {
    const p = pendingRun;
    if (!p) return;
    try {
      const s = await worksRunState(p.run, target);
      if (s.state === 'running') return;
      pendingRun = null;
      runNotice = runOutcomeText(KIND_TITLE[p.kind], { mode: 'model', ...s });
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        pendingRun = null;
        runNotice = runOutcomeText(KIND_TITLE[p.kind], { mode: 'model', state: null });
        return;
      }
      throw e;
    }
  }

  // ---- производное ----

  /** Пространство работы по-человечески (решение 184): имя решения, «Knowledge», «Rules». */
  const workSpace = (w: Work) => spaceLabel({ kind: w.space_kind, name: w.space_name });

  /** Подсказка к `bad_json` на карточке работы: рецепт «Ответ — JSON-объект», если его нет у модели
   * задачи вида (M8.10 §17.6г). */
  function hintOf(w: Work): string {
    if (w.error_class !== 'bad_json') return '';
    const m = models ? modelFor(models, w.kind) : null;
    return badJsonHint(protocolOf(m?.protocol), m?.body_extra);
  }

  /** У вида выбрана модель его задачи («Локальные модели»). */
  const hasModel = (k: WorkKind) => !!(models && modelFor(models, k));
  /** Хоть у одного вида модель есть — общий режим «модель» доступен (вид без модели сервер
   * назовёт в отказе 422). */
  let anyModel = $derived(WORK_KINDS.some(hasModel));
  let modelsHref = $derived(href({ name: 'models', user: target }));

  /** Итог последней ночи по видам. */
  let lastNight = $derived.by(() => {
    const n = usage?.last_night;
    if (!n || !list) return [];
    return list.works.filter((w) => w.origin === 'nightly' && w.night === n);
  });
  const kindTitle = (k: string) => (KIND_TITLE as Record<string, string>)[k] ?? k;
  /** Паузы исполнителя и их подключения (нет в списке — без имени). */
  let pauses = $derived(
    (settings ? pausesOf(settings) : []).map((p) => ({ p, conn: models ? entryOf(models, p.model_id) : null })),
  );
</script>

<section class="panel works-page" aria-labelledby="works-h">
  <h2 id="works-h">Внутренние работы{#if target}: {targetName}{/if}</h2>
  {#if target}
    <p class="viewing" data-testid="works-viewing">
      Страница пользователя <b>{targetName}</b> глазами администратора: настройки, очередь и журнал — его; правки
      записываются в аудит от имени администратора. <a href="#/works">Свои внутренние работы</a>
    </p>
  {/if}
  <p class="muted small">
    Работы памяти над собственными записями: пробные вопросы ночной проверки, кандидаты в Rules и уборка памяти. Знания
    по их итогу не меняются — пробы идут в проверку, кандидатов в Rules и предложения уборки принимает человек
    («Предложения»).
  </p>
  {#if error}<p class="error" role="alert">Не удалось загрузить: {error}</p>{/if}

  {#if pauses.length}
    <!-- паузы исполнителя (§6.2 п. 5; M8.10 — своя у каждого подключения, работы прочих
         подключений идут): что случилось и где снять — у подключения на вкладке «Локальные
         модели» (§17.6г п. 7) -->
    <div class="alert pause" role="note" aria-label="Исполнитель на паузе" data-testid="works-pause">
      {#each pauses as { p, conn }, i (i)}
        <p class="alert-title">
          Исполнитель на паузе с {localTime(p.since)}: {PAUSE_TITLE[p.class] ?? p.class}
        </p>
        {#if conn}<p>Подключение «{conn.name}».</p>{/if}
      {/each}
      <p>Снять паузу — у подключения на вкладке <a href={modelsHref}>Локальные модели</a>.</p>
    </div>
  {/if}
</section>

{#if admin}
  <!-- блок администратора (M7.4 §7.7 п. 2): сводка всех пользователей, имя — вид страницы -->
  <WorksAdmin current={target ?? me.user_id} self={me.user_id} {onexpired} />
{/if}

{#if settings}
  {@const s = settings}
  <section class="panel block" aria-labelledby="works-mode-h">
    <h2 id="works-mode-h">Исполнитель</h2>
    <fieldset class="modes">
      <legend>Общий режим</legend>
      {#each WORKS_MODES as m (m)}
        <label class="opt">
          <input
            type="radio"
            name="works-mode"
            value={m}
            checked={s.mode === m}
            disabled={busy || (m === 'model' && !anyModel)}
            onchange={() => setMode(m)}
          />
          <span><b>{MODE_TITLE[m]}</b> — <span class="muted">{MODE_NOTE[m]}</span>
            {#if m === 'model' && !anyModel}<span class="muted">
                Сначала выберите модели задач на вкладке <a href={modelsHref}>Локальные модели</a>.</span
              >{/if}</span>
        </label>
      {/each}
    </fieldset>
    <div class="kinds">
      {#each WORK_KINDS as k (k)}
        {@const eff = s.effective[k]}
        <div class="kind">
          <label>
            {KIND_TITLE[k]}
            <select value={s.kinds[k] ?? ''} data-kind={k} disabled={busy} onchange={(e) => setKind(k, e.currentTarget.value)}>
              <option value="">как общий ({MODE_TITLE[s.mode]})</option>
              {#each WORKS_MODES as m (m)}<option value={m} disabled={m === 'model' && !hasModel(k)}>{MODE_TITLE[m]}</option>{/each}
            </select>
          </label>
          <!-- у `no_model` причина — строкой ниже со ссылкой (рецензия T13д, Minor 6) -->
          <span class="muted small" data-testid="works-effective-{k}">
            действует: {MODE_TITLE[eff?.mode ?? 'off']}{eff?.reason && eff.reason !== 'no_model' ? ` — ${reasonText(eff.reason)}` : ''}
          </span>
          {#if eff?.reason === 'no_model'}
            <!-- режим «модель» у вида без модели его задачи (M8.10 §17.6г п. 7) -->
            <span class="small no-model" data-testid="works-no-model-{k}">
              Модель для задачи не выбрана — на вкладке <a href={modelsHref}>Локальные модели</a>
            </span>
          {/if}
        </div>
      {/each}
    </div>
    <Notice text={modeNotice} />
    {#if modeError}<p class="error" role="alert" data-testid="works-mode-error">{modeError}</p>{/if}
  </section>
{/if}

{#if usage}
  {@const u = usage}
  <section class="panel block" aria-labelledby="works-night-h">
    <h2 id="works-night-h">Ночь</h2>
    <p data-testid="works-night">{nightText(u.night, now)}</p>
    {#if u.last_night}
      <p class="small">Последняя ночь — {u.last_night}:</p>
      {#if lastNight.length}
        <ul class="small night-list">
          {#each lastNight as w (w.id)}
            <li>{kindTitle(w.kind)}{workSpace(w) ? ` · ${workSpace(w)}` : ''}: {STATE_TEXT[w.state] ?? w.state}{workResultText(w.result) ? ` · ${workResultText(w.result)}` : ''}{w.error_class ? ` · ${outcomeText(w.error_class, null)}` : ''}</li>
          {/each}
        </ul>
      {:else}
        <p class="muted small">Работ в ту ночь не было.</p>
      {/if}
    {:else}
      <p class="muted small">Ночных работ ещё не было.</p>
    {/if}
    {#if settings}
      <!-- сервер ночную проверку не проводит (`[works] check = off` или `enabled = false`):
           выключатель неактивен с причиной — включённая галочка не обещает проверку, которой не
           будет (финальное ревью M7.3, Minor 12) -->
      {@const serverOff = u.check?.server === 'off'}
      <label class="opt">
        <input
          type="checkbox"
          name="works-check"
          checked={settings.check === 'on'}
          disabled={serverOff}
          aria-describedby={serverOff ? 'works-check-off' : undefined}
          onchange={(e) => setCheck(e.currentTarget.checked)}
        />
        {target ? `Ночная проверка памяти пользователя ${targetName}` : 'Ночная проверка моей памяти'}
      </label>
      {#if serverOff}
        <p class="muted small" id="works-check-off" data-testid="works-check-off">{checkOffText(u.check.reason)}</p>
      {/if}
      <Notice text={nightNotice} />
      {#if nightError}<p class="error" role="alert">{nightError}</p>{/if}
    {/if}
  </section>

  <section class="panel block" aria-labelledby="works-queue-h">
    <h2 id="works-queue-h">Очередь работ</h2>
    <div class="row actions">
      {#each RUN_KINDS as k (k)}
        <button type="button" disabled={modeOf(k) === 'off'} onclick={() => (runKind = k)} aria-label="Запустить сейчас: {KIND_TITLE[k]}">
          Запустить сейчас: {KIND_SHORT[k]}
        </button>
      {/each}
    </div>
    {#each RUN_KINDS as k (k)}
      {#if modeOf(k) === 'off'}
        <p class="muted small">{KIND_TITLE[k]}: режим «выкл»{effective[k]?.reason ? ` — ${reasonText(effective[k]!.reason)}` : ''}; запуск — после выбора агента или модели.</p>
      {/if}
    {/each}
    <Notice text={runNotice} />
    {#if list && list.works.length}
      {#if phone}
        <ul class="cards" aria-label="Работы">
          {#each list.works as w (w.id)}
            <li class="card" data-work={w.id}>
              <div class="card-head"><b>{kindTitle(w.kind)}</b> <span>{STATE_TEXT[w.state] ?? w.state}</span></div>
              {#if workSpace(w)}<div class="small work-space" data-testid="work-space">{workSpace(w)}</div>{/if}
              <div class="small">{localTime(w.created_at)} · {MODE_TITLE[w.mode]} · {ORIGIN_TEXT[w.origin] ?? w.origin}</div>
              {#if workResultText(w.result) || w.error_class}
                <div class="small">{workResultText(w.result)}{w.error_class ? ` ${outcomeText(w.error_class, null)}` : ''}</div>
              {/if}
              <WorkDetails work={w} hint={hintOf(w)} />
              <div class="small muted"><code>{w.id}</code> · записей {w.items.length}</div>
            </li>
          {/each}
        </ul>
      {:else}
        <div class="table-wrap">
          <table aria-label="Работы">
            <thead><tr><th>Создана</th><th>Вид</th><th>Исполнитель</th><th>Откуда</th><th>Состояние</th><th>Итог</th></tr></thead>
            <tbody>
              {#each list.works as w (w.id)}
                <tr data-work={w.id}>
                  <td class="nowrap">{localTime(w.created_at)}<div class="muted small"><code>{w.id}</code></div></td>
                  <td>
                    {kindTitle(w.kind)}
                    {#if workSpace(w)}<div class="work-space" data-testid="work-space">{workSpace(w)}</div>{/if}
                    <div class="muted small">записей {w.items.length}</div>
                  </td>
                  <td>{MODE_TITLE[w.mode]}</td>
                  <td>{ORIGIN_TEXT[w.origin] ?? w.origin}{w.night ? ` ${w.night}` : ''}</td>
                  <td>{STATE_TEXT[w.state] ?? w.state}</td>
                  <td class="result">
                    {workResultText(w.result)}{w.error_class ? ` ${outcomeText(w.error_class, null)}` : ''}
                    <WorkDetails work={w} hint={hintOf(w)} />
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    {:else if list}
      <p class="muted">Работ пока не было.</p>
    {/if}
  </section>

  <p class="muted small block-note" data-testid="works-tokens-link">
    Токены моделей, предел и журнал вызовов — на вкладке <a href={modelsHref}>Локальные модели</a>.
  </p>
{/if}

<FormDialog
  open={runKind !== null}
  confirm
  title={runKind ? `Запустить «${KIND_TITLE[runKind]}» сейчас?` : ''}
  description={runKind && modeOf(runKind) === 'model'
    ? 'Подключённая модель получит пакет сейчас, вне окна ночи; токены — из пределов суток и месяца. Ручных запусков вида — до 4 пакетов за сутки UTC.'
    : 'Работа встанет в очередь агента: он возьмёт её в своей сессии (memory_recall event=work), когда закончит текущий шаг.'}
  submit="Запустить"
  onsubmit={startRun}
  onclose={() => (runKind = null)}
/>

<style>
  .block {
    margin-top: 16px;
  }
  .small {
    font-size: 13px;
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
  .block-note {
    margin: 16px 0 0;
  }
  .no-model {
    flex-basis: 100%;
    overflow-wrap: anywhere;
  }
  .modes {
    display: grid;
    gap: 8px;
    min-width: 0;
    margin: 0 0 12px;
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .opt {
    display: flex;
    gap: 8px;
    align-items: flex-start;
  }
  .opt input {
    margin-top: 4px;
    flex: none;
  }
  .kinds {
    display: grid;
    gap: 10px;
  }
  .kind {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: center;
  }
  .kind label {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  /* телефон: подпись вида — над выбором у обоих видов (одно выравнивание, ревью r1) */
  @media (max-width: 719px) {
    .kind label {
      flex-direction: column;
      align-items: flex-start;
      gap: 4px;
    }
  }
  .actions {
    margin: 12px 0 8px;
  }
  .night-list {
    margin: 4px 0 8px;
    padding-left: 20px;
  }
  .nowrap {
    white-space: nowrap;
  }
  .result {
    min-width: 160px;
  }
  /* пространство работы — по имени, заметно (решение 184) */
  .work-space {
    font-weight: 600;
    overflow-wrap: anywhere;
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
  /* вид и итог переносятся по словам, а не посреди слова (длинный итог препроцессинга, M8.4) */
  .card-head > * {
    overflow-wrap: break-word;
  }
  td {
    vertical-align: top;
  }
</style>
