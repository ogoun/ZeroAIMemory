<script lang="ts">
  // «Администрирование → Обновление» (#/admin/update; M8.9, спецификация
  // `docs/specs/2026-12-03-m8.9-auto-update.md` §7, API — §5.4; ленивый чанк; образец — «Копии»):
  // версия, платформа и сборка сервера, режим запуска; проверка выпусков («Проверить сейчас»:
  // `POST /admin/update/check`, 429 — «не чаще раза в минуту» или «уже идёт» (по `code` тела),
  // 409 выключенной проверки — словами сервера); доступная версия с датой, архивом, «Что нового»
  // и ссылкой на выпуск; «Обновить до …» — подтверждение текстом §7 (окно на каркасе
  // `FormDialog`, рискованное — фокус на «Отмена»), `POST /admin/update/apply {version}`; 400 и
  // 409 (задача уже идёт, режим без кнопки, идёт копия) — `detail` сервера строкой на странице,
  // прочее — в окне. Режим без кнопки — причина и команда (`mode.reason`). Ход задачи — шаги
  // «копия → … → готово», опрос `GET /admin/update` раз в 3 с, пока задача не итоговая (скрытая
  // вкладка не опрашивает, уход со страницы — конец опроса); сервер не отвечает во время задачи
  // (сеть, 502–504) — «Сервер перезапускается…» и опрос дальше; не отвечает уже при открытии
  // страницы — «Сервер недоступен, жду…» и тот же опрос; прочий отказ опроса — ошибкой вместо
  // «перезапускается…», плашка одна (`pollFailed`, M8.10 §11, D63); вида ещё нет — опрос идёт и
  // после прочего отказа (`pollNeeded`); не отвечает 20 мин и дольше (с первого неудачного опроса
  // подряд, `downSince`: смена плашки отсчёт не сбрасывает) — что проверить (`stuckHint`), опрос
  // продолжается; вернулся — обычный вид: новая версия, итог задачи строкой «Последнее обновление»
  // (с именем копии перед обновлением). Без задачи — разовая загрузка. Клиенты `zam` по машинам —
  // таблица (телефон — карточки; длинное — многоточием, полное — в `title` ячейки), старее
  // сервера — «обновится при старте сессии». Свежие ответы — в отметку меню (`update.svelte.ts`).
  // Чужие значения (текст выпуска, имена машин, версии, платформы, причины) — только текстом:
  // никакого `{@html}`; текст выпуска (Markdown GitHub) — как есть, `white-space: pre-wrap`, без
  // разбора разметки (решение контроллера задачи 7). Ссылка на выпуск — только `https://`.
  // **[решение исполнителя M8.9]**: версия сервера сменилась, пока страница открыта (обновление
  // прошло), — подсказка «Обновить страницу»: в вкладке остался WebUI прежней версии, а ленивые
  // чанки прежней сборки новый сервер уже не отдаёт.
  import { onMount } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import { ApiError, applyUpdate, checkUpdate, errorText, getUpdate, type UpdateView } from '../lib/api';
  import { bytesText, dateTime, hhmm, sinceText } from '../lib/backups';
  import {
    UPDATE_POLL_MS,
    UPDATE_REQUEST_MS,
    checkLine,
    clientNote,
    dateOnly,
    isTerminal,
    jobSteps,
    modeText,
    pollFailed,
    pollNeeded,
    rateText,
    releaseUrl,
    resultText,
    stateText,
    stuckHint,
  } from '../lib/update';
  import { noteUpdate } from '../lib/update.svelte';
  import { viewport } from '../lib/viewport.svelte';

  let { onexpired }: { onexpired: () => void } = $props();

  /** Подтверждение перед обновлением — текст §7. */
  const CONFIRM =
    'Сервер остановится на время обновления (обычно 1–3 мин, дольше — если обновляются базы). Перед этим — копия каталога данных.';
  /** Итог «Обновить» — пока задача идёт (дальше — строка «Последнее обновление»). */
  const STARTED = 'Обновление запущено: его ход — ниже.';

  let st = $state<UpdateView | null>(null);
  let error = $state('');
  /** Время ответа: давность считается от него, а не от часов отрисовки. */
  let now = $state(Date.now());
  /** Сервер не отвечает во время задачи обновления (перезапуск) или при открытии страницы: плашка
   * ожидания с момента первого сбоя (`downSince`). */
  let restarting = $state<number | null>(null);
  /** Момент первого неудачного опроса подряд; снимает его только ответ сервера (`show`). */
  let downSince = $state<number | null>(null);
  /** Момент последнего неудачного опроса — срок недоступности для подсказки. */
  let downAt = $state(0);
  /** Версия сервера в первом ответе страницы: другая позже — сервер обновлён, WebUI вкладки —
   * прежний. */
  let firstVersion = $state<string | null>(null);
  let confirmApply = $state(false);
  let sending = $state(false);
  let checking = $state(false);
  let actionMsg = $state('');
  let checkMsg = $state('');
  /** Поколение запроса: ответ устаревшего опроса не затирает свежий. */
  let seq = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let alive = true;

  /** 401 — сессия кончилась (вход поверх оболочки); 403 — настоящий отказ: отказ CSRF повторяет
   * `send` (M8.10 §17.6б п. 3), повторный вход его не лечит — показывается текстом. */
  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  /** Опрос нужен: задача не итоговая, сервер перезапускается или вида ещё нет (`pollNeeded`). */
  const active = (): boolean => pollNeeded(restarting, st);

  /** Пока идёт задача — следующий опрос через 3 с после ответа (медленный сервер не копит
   * запросы); скрытая вкладка не опрашивает. */
  function plan() {
    clearTimeout(timer);
    timer = undefined;
    if (alive && active() && !document.hidden) timer = setTimeout(load, UPDATE_POLL_MS);
  }

  /** Свежий ответ сервера — на страницу и в отметку меню. */
  function show(r: UpdateView) {
    st = r;
    now = Date.now();
    error = '';
    restarting = null;
    downSince = null;
    firstVersion ??= r.current;
    noteUpdate(r);
    if (actionMsg === STARTED && (!r.job || isTerminal(r.job.state))) actionMsg = '';
  }

  async function load() {
    const my = ++seq;
    // срок запроса: повисший опрос — как недоступный сервер, следующий — по расписанию
    const ctl = new AbortController();
    const limit = setTimeout(
      () => ctl.abort(new DOMException('опрос не ответил вовремя', 'TimeoutError')),
      UPDATE_REQUEST_MS,
    );
    try {
      const r = await getUpdate(ctl.signal);
      if (my !== seq) return;
      show(r);
    } catch (e) {
      if (my !== seq) return;
      if (expired(e)) return;
      // сервер недоступен, пока идёт задача (перезапуск) или уже при открытии страницы (вида ещё
      // нет), — ждём его, опрос продолжается; прочий отказ — ошибкой; плашка одна (D63)
      const at = Date.now();
      const p = pollFailed(downSince, e, active(), at, errorText(e));
      downSince = p.downSince;
      downAt = at;
      restarting = p.restarting;
      error = p.error;
    } finally {
      clearTimeout(limit);
    }
    plan();
  }

  onMount(() => {
    const onvis = () => {
      if (document.hidden) {
        clearTimeout(timer);
        timer = undefined;
      } else if (active()) {
        void load();
      }
    };
    document.addEventListener('visibilitychange', onvis);
    void load();
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onvis);
    };
  });

  /** «Проверить сейчас»: ответ — новый вид страницы; отказ — строкой рядом с кнопкой. */
  async function checkNow() {
    checking = true;
    checkMsg = '';
    try {
      const r = await checkUpdate();
      seq++;
      show(r);
      checkMsg = r.check.error ? '' : r.available ? `Проверено: доступна ${r.available.version}.` : 'Проверено: новой версии нет.';
    } catch (e) {
      if (expired(e)) return;
      checkMsg = e instanceof ApiError && e.status === 429 ? rateText(e.retryAfter, e.problem?.code) : errorText(e);
    } finally {
      checking = false;
    }
    plan();
  }

  /** «Обновить»: ошибка — в окне (исключение), окно открыто; задача начата или отказ 400/409
   * (версия не та, задача уже идёт, режим без кнопки, идёт копия) — итог строкой и вид перечитан
   * до закрытия окна: фокус при закрытии — на строку итога, а не на выключенную кнопку. */
  async function apply() {
    const v = st?.available?.version;
    if (!v) return;
    sending = true;
    actionMsg = '';
    try {
      const r = await applyUpdate(v);
      seq++;
      if (st) st = { ...st, job: r.job };
      actionMsg = isTerminal(r.job.state) ? '' : STARTED;
    } catch (e) {
      if (expired(e)) return;
      if (!(e instanceof ApiError && (e.status === 400 || e.status === 409))) throw new Error(errorText(e));
      actionMsg = e.message;
    } finally {
      sending = false;
    }
    await load();
    confirmApply = false;
  }

  /** Итог действия на странице — фокус после закрытия окна. */
  const actionStatus = () =>
    document.querySelector('[data-testid="update-action"]') ?? document.querySelector('[data-testid="update-job"]');

  let phone = $derived(viewport.current === 'phone');
  let running = $derived(!!st?.job && !isTerminal(st.job.state));
  let busy = $derived(running || sending || restarting !== null);
  let stuck = $derived(downSince === null ? null : stuckHint(downSince, downAt, st?.mode ?? null));
</script>

<section class="panel update-page">
  <h2>Обновление</h2>
  {#if error}<p class="error" role="alert">Не удалось получить сведения об обновлении: {error}</p>{/if}
  {#if restarting !== null}
    <p class="warn" role="status" data-testid="update-restarting">
      {#if st}
        Сервер перезапускается… Страница ждёт его (не отвечает с {hhmm(new Date(restarting).toISOString())}; обычно
        это 1–3 мин, дольше — если обновляются базы).
      {:else}
        Сервер недоступен, жду… (не отвечает с {hhmm(new Date(restarting).toISOString())}).
      {/if}
    </p>
  {/if}
  <!-- живая область есть всегда: подсказка, появившаяся через 20 мин, доходит до программы
       чтения с экрана -->
  <div role="status" aria-live="polite" data-testid="update-stuck-live">
    {#if stuck}
      <p class="warn stuck" data-testid="update-stuck">
        Сервер не отвечает {stuck.minutes} мин. Проверьте службу: <code>{stuck.status}</code>, журнал <code>{stuck.log}</code
        >{#if stuck.journal}, <code>{stuck.journal}</code>{/if}.
      </p>
    {/if}
  </div>

  {#if st}
    {@const v = st}
    {#if firstVersion && v.current !== firstVersion}
      <div class="note" role="note" data-testid="update-reload">
        <p>Сервер обновлён до {v.current}: в этой вкладке — WebUI прежней версии.</p>
        <button type="button" class="primary" onclick={() => location.reload()}>Обновить страницу</button>
      </div>
    {/if}

    <dl class="facts">
      <div>
        <dt>Сервер</dt>
        <dd data-testid="update-server">{v.current} · {v.platform} · {v.flavor}</dd>
      </div>
      <div>
        <dt>Запуск</dt>
        <dd data-testid="update-mode">{modeText(v.mode)}</dd>
      </div>
      <div>
        <dt>Проверка выпусков</dt>
        <dd>
          <span data-testid="update-check">{checkLine(v.check, now)}</span>
          {#if !v.check.enabled}
            <div class="muted small">
              Включается в конфигурации сервера: <code>[update] check = true</code> (затем — перезапуск сервера).
            </div>
          {/if}
        </dd>
      </div>
    </dl>
    {#if v.check.error}
      <p class="small error-text" data-testid="update-check-error">Последняя проверка не удалась: {v.check.error}</p>
    {/if}
    <div class="row actions">
      <button type="button" disabled={checking || restarting !== null} onclick={checkNow}>Проверить сейчас</button>
    </div>
    {#if checkMsg}<p class="small msg" role="status" data-testid="update-check-msg">{checkMsg}</p>{/if}

    {#if !v.mode.can_apply}
      <div class="note" role="note" data-testid="update-mode-reason">
        <p class="note-title">Обновление кнопкой недоступно</p>
        <p class="reason">{v.mode.reason ?? 'обновление кнопкой в этом режиме недоступно'}</p>
      </div>
    {/if}

    <h3>Новая версия</h3>
    {#if v.available}
      {@const a = v.available}
      {@const url = releaseUrl(a.html_url)}
      <div class="release" data-testid="update-available">
        <p>
          <b>Доступна {a.version}</b>{#if a.published_at}{` от ${dateOnly(a.published_at)}`}{/if}
          <span class="muted small">· архив {a.asset.name}, {bytesText(a.asset.size)}</span>
        </p>
        {#if v.mode.can_apply}
          <div class="row actions">
            <button type="button" class="primary" disabled={busy} onclick={() => (confirmApply = true)}>Обновить до {a.version}</button>
          </div>
        {/if}
        <details>
          <summary>Что нового</summary>
          {#if a.notes.trim()}
            <pre class="notes" data-testid="update-notes">{a.notes}</pre>
          {:else}
            <p class="muted small">Текста выпуска нет.</p>
          {/if}
        </details>
        {#if url}<a class="small" href={url} target="_blank" rel="noopener noreferrer">выпуск на GitHub</a>{/if}
      </div>
    {:else}
      <p class="muted" data-testid="update-none">
        {v.check.enabled ? (v.check.checked_at ? 'Новой версии нет.' : 'Выпуски ещё не проверялись.') : 'Новые версии не ищутся: проверка выпусков выключена.'}
      </p>
    {/if}
    {#if v.newer_without_asset}
      <p class="small muted" data-testid="update-without-asset">
        {#if v.newer_missing === 'no_sums'}
          Вышла {v.newer_without_asset}: в выпуске нет SHA256SUMS — обновление кнопкой невозможно.
        {:else}
          Вышла {v.newer_without_asset}, но комплекта для {v.platform} · {v.flavor} в выпуске нет: обновите вручную.
        {/if}
      </p>
    {/if}

    {#if v.job && !isTerminal(v.job.state)}
      {@const j = v.job}
      {@const steps = jobSteps(j.state)}
      <div class="job" role="status" data-testid="update-job">
        <p><b>Обновление {j.from} → {j.to}</b> <span class="muted">с {hhmm(j.started_at)}</span>: {stateText(j)}…</p>
        {#if steps.length}
          <ol class="progress" aria-label="Ход обновления">
            {#each steps as s (s.label)}
              <li class={s.mark} aria-current={s.mark === 'current' ? 'step' : undefined}>{s.label}</li>
            {/each}
          </ol>
        {/if}
        {#if j.message}
          <p class="muted small">{j.state === 'requested' ? `копия перед обновлением: ${j.message}` : j.message}</p>
        {/if}
      </div>
    {:else if v.job}
      {@const j = v.job}
      <p class="small last" data-testid="update-last">
        Последнее обновление: {j.from} → {j.to}, {dateTime(j.updated_at)} —
        <span class={j.state === 'done' ? 'ok' : 'error-text'}>{resultText(j)}</span>
      </p>
      {#if j.backup}<p class="small muted last" data-testid="update-last-backup">копия перед обновлением: {j.backup}</p>{/if}
    {/if}
    {#if actionMsg}<p class="small msg" role="status" tabindex="-1" data-testid="update-action">{actionMsg}</p>{/if}

    <h3>Клиенты zam</h3>
    {#if !v.clients.length}
      <p class="muted">Клиенты zam ещё не обращались к серверу после его запуска.</p>
    {:else if phone}
      <!-- телефон: строки таблицы — карточками (как «Копии») -->
      <ul class="cards" aria-label="Клиенты zam">
        {#each v.clients as c (c.machine)}
          {@const note = clientNote(c, v.current)}
          <li class="card" data-client={c.machine}>
            <b>{c.machine}</b>
            <div class="small">{c.version} · {c.platform}</div>
            <div class="small muted">{dateTime(c.last_seen)} ({sinceText(c.last_seen, now)})</div>
            {#if note}<div class="small stale">{note}</div>{/if}
          </li>
        {/each}
      </ul>
    {:else}
      <div class="table-wrap clients">
        <table>
          <thead>
            <tr><th>Машина</th><th>Версия</th><th>Платформа</th><th>Последний запрос</th></tr>
          </thead>
          <tbody>
            {#each v.clients as c (c.machine)}
              {@const note = clientNote(c, v.current)}
              <!-- значения — из заголовков любого запроса: длинные обрезаются, полные — в
                   подсказке -->
              <tr data-client={c.machine}>
                <td title={c.machine}><span class="clip">{c.machine}</span></td>
                <td title={c.version}><span class="clip">{c.version}</span></td>
                <td title={c.platform}><span class="clip">{c.platform}</span></td>
                <td>
                  <span class="nowrap">{dateTime(c.last_seen)}</span> <span class="muted nowrap">({sinceText(c.last_seen, now)})</span>
                  {#if note}<div class="small stale">— {note}</div>{/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
    {#if v.clients.length}
      <p class="muted small">
        Список — в памяти сервера: после его перезапуска наполняется заново по запросам клиентов. Клиент старее
        сервера обновляется сам при следующем старте сессии агента, если автообновление не выключено; вручную —
        <code>zam update</code> на его машине.
      </p>
    {/if}
  {:else if !error && restarting === null}
    <p class="muted">Загрузка…</p>
  {/if}
</section>

<!-- подтверждение — окно на общем каркасе (§6.14 п. 1): сервер останавливается — рискованное
     (`cautious`): фокус на «Отмена», Enter не начинает обновление -->
<FormDialog
  open={confirmApply}
  confirm
  cautious
  title={`Обновить сервер до ${st?.available?.version ?? ''}?`}
  description={CONFIRM}
  submit="Обновить"
  busy={sending}
  refocus={actionStatus}
  onsubmit={apply}
  onclose={() => (confirmApply = false)}
/>

<style>
  h3 {
    margin: 20px 0 8px;
    font-size: 15px;
    font-weight: 600;
  }
  .small {
    font-size: 13px;
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 12px 24px;
    margin: 0 0 12px;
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
  .actions {
    margin: 12px 0 8px;
  }
  .msg,
  .last,
  .stuck,
  .reason,
  .release p {
    overflow-wrap: anywhere;
  }
  /* причина режима без кнопки, «Обновить страницу» — нейтральная рамка: не тревога */
  .note {
    margin: 12px 0;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-left: 4px solid var(--callout-note);
    border-radius: 6px;
  }
  .note p {
    margin: 4px 0;
  }
  .note button {
    margin-top: 4px;
  }
  .note-title {
    font-weight: 600;
  }
  .release p {
    margin: 4px 0;
  }
  .release details {
    margin: 8px 0 4px;
  }
  .release summary {
    cursor: pointer;
  }
  /* текст выпуска — чужое содержимое: как есть, с переносом длинных строк и своей прокруткой */
  .notes {
    margin: 6px 0 0;
    padding: 8px 10px;
    max-height: 24rem;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: var(--code-bg);
    border-radius: 6px;
    font-size: 13px;
  }
  .job {
    margin: 12px 0;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow-wrap: anywhere;
  }
  .job p {
    margin: 4px 0;
  }
  /* шаги хода: «копия → загрузка → …»; пройденные — зелёные, текущий — жирный */
  .progress {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 0;
    margin: 6px 0;
    padding: 0;
    list-style: none;
    font-size: 13px;
  }
  .progress li + li::before {
    content: '→';
    margin: 0 6px;
    color: var(--muted);
    font-weight: 400;
  }
  .progress .done {
    color: var(--callout-tip);
  }
  .progress .current {
    font-weight: 600;
  }
  .progress .todo {
    color: var(--muted);
  }
  .ok {
    color: var(--callout-tip);
  }
  .error-text {
    color: var(--danger);
  }
  .stale {
    color: var(--warn-text);
  }
  /* имя машины, версия, платформа — чужие значения: столбцы постоянной доли ширины, длинное —
     обрезка многоточием, полное — в `title` ячейки; таблица не шире области, строки — в одну-две
     строки текста */
  .clients table {
    table-layout: fixed;
  }
  .clients th:nth-child(1) {
    width: 34%;
  }
  .clients th:nth-child(2) {
    width: 19%;
  }
  .clients th:nth-child(3) {
    width: 17%;
  }
  .clip {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .nowrap {
    white-space: nowrap;
  }
  .cards {
    list-style: none;
    margin: 0;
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
</style>
