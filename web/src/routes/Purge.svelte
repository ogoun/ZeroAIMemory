<script lang="ts">
  // «Администрирование → Очистка» (#/admin/purge; M8.2 §2.4; ленивый чанк): автоматически сервер
  // ничего не удаляет — здесь администратор очищает историю вручную. Форма сразу на виду:
  // пользователь (все или один), флажки видов, одно условие («старше даты» — местная дата, начало
  // дня, или «оставить N последних»); «Показать, что будет удалено» — предпросмотр
  // (`POST /admin/purge` с `dry_run: true`, таблица чисел по видам и пользователям, журнал аудита —
  // строкой), затем «Очистить…» — подтверждение в окне на общем каркасе `FormDialog` (`danger`,
  // фокус на «Отмена»). Поля изменились после предпросмотра — «Очистить» выключена до нового
  // предпросмотра. Очистка — задание сервера: ход («идёт с ЧЧ:ММ, удалено N») — опросом
  // `GET /admin/purge` раз в 1,5 с (скрытая вкладка не опрашивает), итог — той же таблицей.
  // Пояснение: копии сохраняют удалённое до ротации, `VACUUM` не запускается.
  import { onMount } from 'svelte';
  import FormDialog from '../components/FormDialog.svelte';
  import {
    ApiError,
    errorText,
    purgePreview,
    purgeState,
    startPurge,
    type PurgeKind,
    type PurgeResult,
    type PurgeState,
    type User,
  } from '../lib/api';
  import {
    KEEP_LAST_MAX,
    PURGE_KINDS,
    PURGE_POLL_MS,
    condText,
    formError,
    kindTitle,
    kindCount,
    requestKey,
    requestOf,
    totalOf,
    userKinds,
  } from '../lib/purge';
  import { localTime } from '../lib/time';

  let { users, onexpired }: { users: User[]; onexpired: () => void } = $props();

  let user = $state('');
  let kinds = $state<PurgeKind[]>([]);
  let mode = $state<'before' | 'keep'>('before');
  let date = $state('');
  let keep = $state<string | number | null>(10);
  let checkError = $state('');
  let error = $state('');
  let loading = $state(false);
  let preview = $state<PurgeResult | null>(null);
  let previewKey = $state('');
  let st = $state<PurgeState | null>(null);
  let confirm = $state(false);
  let sending = $state(false);
  let actionMsg = $state('');
  let seq = 0;
  /** Очистка запущена отсюда: её конец (даже до первого опроса) снимает предпросмотр. */
  let awaiting = false;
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

  const form = () => ({ user, kinds, mode, date, keep });

  /** Пока идёт очистка — следующий опрос через 1,5 с после ответа; скрытая вкладка не опрашивает. */
  function plan() {
    clearTimeout(timer);
    timer = undefined;
    if (alive && st?.running && !document.hidden) timer = setTimeout(load, PURGE_POLL_MS);
  }

  async function load() {
    const my = ++seq;
    try {
      const r = await purgeState();
      if (my !== seq) return;
      const finished = (st?.running || awaiting) && !r.running;
      st = r;
      error = '';
      // итог очистки — предпросмотр устарел
      if (finished) {
        awaiting = false;
        preview = null;
        actionMsg = 'Очистка закончена: итог — ниже.';
      }
    } catch (e) {
      if (my !== seq) return;
      if (expired(e)) return;
      error = errorText(e);
    }
    plan();
  }

  onMount(() => {
    const onvis = () => {
      if (document.hidden) {
        clearTimeout(timer);
        timer = undefined;
      } else if (st?.running) {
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

  async function showPreview() {
    checkError = formError(form()) ?? '';
    if (checkError) return;
    const req = requestOf(form());
    loading = true;
    error = '';
    actionMsg = '';
    try {
      preview = await purgePreview(req);
      previewKey = requestKey(req);
    } catch (e) {
      if (expired(e)) return;
      preview = null;
      error = errorText(e);
    } finally {
      loading = false;
    }
  }

  /** «Очистить»: ошибка — в окне (исключение), окно открыто; запущено или уже идёт — итог строкой
   * и ход перечитан до закрытия окна. */
  async function run() {
    if (!preview) return;
    sending = true;
    actionMsg = '';
    try {
      await startPurge(requestOf(form()));
      awaiting = true;
      actionMsg = 'Очистка запущена: её ход — ниже.';
    } catch (e) {
      if (expired(e)) return;
      if (!(e instanceof ApiError && e.status === 409)) throw new Error(errorText(e));
      actionMsg = e.message;
    } finally {
      sending = false;
    }
    await load();
    confirm = false;
  }

  let people = $derived([...users].sort((a, b) => a.name.localeCompare(b.name)));
  let current = $derived(formError(form()) ? '' : requestKey(requestOf(form())));
  let stale = $derived(!!preview && previewKey !== current);
  let total = $derived(preview ? totalOf(preview) : 0);
  let running = $derived(!!st?.running);
  const time = (ts: string) => localTime(ts, { hour: '2-digit', minute: '2-digit' });
  const when = (ts: string) =>
    localTime(ts, { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' });
  const actionStatus = () => document.querySelector('[data-testid="purge-action"]') ?? document.querySelector('[data-testid="purge-running"]');
</script>

{#snippet table(r: PurgeResult, label: string)}
  {@const cols = userKinds(r)}
  {#if cols.length}
    <div class="table-wrap">
      <table aria-label={label}>
        <thead>
          <tr>
            <th>Пользователь</th>
            {#each cols as k (k)}<th class="num">{kindTitle(k)}</th>{/each}
          </tr>
        </thead>
        <tbody>
          {#each r.users as u (u.user)}
            <tr data-user={u.user}>
              <td>{u.login}{#if u.error}<div class="error-text small">{u.error}</div>{/if}</td>
              {#each cols as k (k)}<td class="num">{u.counts[k] ?? 0}</td>{/each}
            </tr>
          {/each}
        </tbody>
        {#if r.users.length > 1}
          <tfoot>
            <tr>
              <th>Всего</th>
              {#each cols as k (k)}<th class="num">{r.totals[k] ?? 0}</th>{/each}
            </tr>
          </tfoot>
        {/if}
      </table>
    </div>
  {/if}
  {#if r.system}
    <p class="small" data-testid="purge-audit">
      Журнал аудита (вся системная база): {kindCount('audit', r.system.audit ?? 0)}{#if r.system.error}
        <span class="error-text"> — {r.system.error}</span>{/if}
    </p>
  {/if}
{/snippet}

<section class="panel purge-page">
  <h2>Очистка</h2>
  <p class="small">
    Сервер сам ничего не удаляет: история и корзина хранятся, пока их не очистит администратор. Очищенное не вернуть —
    восстановления после очистки нет. Сначала посмотрите, что будет удалено, затем подтвердите.
  </p>

  <form
    class="purge-form"
    aria-label="Что очищать"
    onsubmit={(e) => {
      e.preventDefault();
      void showPreview();
    }}
  >
    <label class="user">
      Пользователь
      <select bind:value={user} disabled={running}>
        <option value="">все</option>
        {#each people as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
      </select>
    </label>

    <fieldset disabled={running}>
      <legend>Что очищать</legend>
      {#each PURGE_KINDS as k (k.kind)}
        <label class="opt">
          <input type="checkbox" value={k.kind} bind:group={kinds} />
          <span><b>{k.title}</b> <span class="muted">— {k.hint}</span></span>
        </label>
      {/each}
    </fieldset>

    <fieldset disabled={running}>
      <legend>Условие</legend>
      <div class="cond">
        <label class="opt"><input type="radio" name="purge-mode" value="before" bind:group={mode} /> Старше даты</label>
        <input type="date" bind:value={date} disabled={mode !== 'before'} aria-label="Дата: удалить то, что старше её начала" />
      </div>
      <div class="cond">
        <label class="opt"><input type="radio" name="purge-mode" value="keep" bind:group={mode} /> Оставить N последних</label>
        <input
          type="number"
          min="0"
          max={KEEP_LAST_MAX}
          step="1"
          inputmode="numeric"
          bind:value={keep}
          disabled={mode !== 'keep'}
          aria-label="N — сколько последних оставить"
        />
      </div>
      <p class="muted small">
        «Старше даты» — по времени ревизии, удаления в корзину или строки (начало дня по местному времени). «Оставить N
        последних»: у версий — N последних ревизий каждого объекта (текущая остаётся всегда и входит в N); у корзины,
        аудита и счётчиков — N самых новых строк.
      </p>
    </fieldset>

    {#if checkError}<p class="error" role="alert">{checkError}</p>{/if}
    <div class="row actions">
      <button type="submit" class="primary" disabled={loading || running}>Показать, что будет удалено</button>
      <button
        type="button"
        class="danger"
        disabled={!preview || stale || total === 0 || running || sending}
        onclick={() => (confirm = true)}>Очистить…</button
      >
    </div>
  </form>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if preview}
    <h3>Будет удалено ({condText(preview)})</h3>
    {#if stale}
      <p class="warn small" role="status">Условия изменились после предпросмотра — покажите, что будет удалено, заново.</p>
    {/if}
    {#if total === 0}<p class="muted" data-testid="purge-nothing">По этим условиям удалять нечего.</p>{/if}
    {@render table(preview, 'Будет удалено')}
  {/if}

  {#if st?.running}
    <p class="warn" role="status" data-testid="purge-running">
      Очистка идёт с {time(st.running.started_at)}: удалено {st.running.done}…
    </p>
  {:else if st?.last_run}
    {@const l = st.last_run}
    <h3>Последняя очистка</h3>
    <p class="small" role="status" data-testid="purge-last-run">
      {#if l.ok}
        <span class="ok">Готово {when(l.finished_at)}</span> ({condText(l.result)}): удалено {totalOf(l.result)}.
      {:else}
        <span class="error-text">Очистка {when(l.finished_at)} закончилась с ошибкой: {l.error ?? 'причина не известна'}</span>
      {/if}
    </p>
    {#if l.result?.totals}{@render table(l.result, 'Удалено')}{/if}
  {/if}
  {#if actionMsg}<p class="small" role="status" tabindex="-1" data-testid="purge-action">{actionMsg}</p>{/if}

  <h3>Копии и место на диске</h3>
  <ul class="small notes">
    <li>
      В уже сделанных копиях удалённое остаётся, пока копии не уйдут ротацией или их не удалят на странице «Копии».
    </li>
    <li>
      <code>VACUUM</code> не запускается (на HDD это долго): файлы баз не уменьшаются, освобождённое место занимают новые
      записи. Файлы вложений без ссылок удалит сборщик мусора блобов.
    </li>
    <li>Очистка идёт пачками и работу не останавливает: агенты и WebUI пишут между пачками.</li>
  </ul>
</section>

<FormDialog
  open={confirm}
  confirm
  danger
  title="Очистить навсегда?"
  submit="Очистить"
  busy={sending}
  refocus={actionStatus}
  onsubmit={run}
  onclose={() => (confirm = false)}
>
  {#if preview}
    <p>
      {preview.user ? `Пользователь ${preview.users[0]?.login ?? preview.user}` : 'Все пользователи'}, {condText(preview)}:
    </p>
    <ul class="confirm-list">
      {#each preview.kinds as k (k)}
        <li>{kindTitle(k)} — {kindCount(k, preview.totals[k] ?? 0)}</li>
      {/each}
    </ul>
    <p class="warn">Удалённое не вернуть. В уже сделанных копиях оно остаётся до ротации копий.</p>
  {/if}
</FormDialog>

<style>
  h3 {
    margin: 20px 0 8px;
    font-size: 15px;
    font-weight: 600;
  }
  .small {
    font-size: 13px;
  }
  .purge-form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
    max-width: 760px;
  }
  .user {
    display: grid;
    gap: 4px;
    justify-items: start;
    min-width: 0;
  }
  /* длинное имя пользователя в списке не раздвигает страницу шире телефона */
  .user select {
    min-width: 0;
    max-width: 100%;
  }
  fieldset {
    display: grid;
    gap: 6px;
    /* длинная подсказка вида не раздвигает форму шире телефона */
    min-width: 0;
    margin: 0;
    padding: 8px 12px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  legend {
    padding: 0 4px;
    font-weight: 600;
  }
  .opt {
    display: flex;
    gap: 8px;
    align-items: baseline;
    overflow-wrap: anywhere;
  }
  .cond {
    display: flex;
    gap: 8px 12px;
    align-items: center;
    flex-wrap: wrap;
  }
  .cond input[type='number'] {
    width: 9em;
  }
  .actions {
    margin: 4px 0 0;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .ok {
    color: var(--callout-tip);
  }
  .error-text {
    color: var(--danger);
  }
  .notes {
    margin: 4px 0 8px;
    padding-left: 20px;
  }
  .notes li {
    margin: 4px 0;
  }
  .confirm-list {
    margin: 4px 0 8px;
    padding-left: 20px;
  }
</style>
