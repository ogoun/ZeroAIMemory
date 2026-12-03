<script lang="ts">
  // Vault (§7.6): секреты пользователя в области пространства — метаданные и маска; «Показать»
  // запрашивает значение (`?reveal=1`, ответ no-store, раскрытие записывается в аудит).
  // Значение живёт в состоянии только пока показано (не дольше REVEAL_MS), в консоль и
  // хранилища браузера не попадает. Без мастер-ключа список виден (`locked: true` в ответе),
  // «Показать» неактивна, над списком — баннер vault-locked (§7.6). Записи окружения (`host`,
  // `environment`, M4.5 §8) несут открытые поля (назначение, адрес, ограничения, заметки) и
  // могут не иметь значения: тогда «Показать» сообщает, что значения нет.
  // M7.6 (решение 167): «Новая запись», «Изменить» и «Удалить» (подтверждение) — окно записи
  // `VaultForm` (ленивый чанк по нажатию): значение только для записи, при правке пусто — прежнее.
  import { onDestroy, untrack } from 'svelte';
  import FormDialog from './FormDialog.svelte';
  import Notice from './Notice.svelte';
  import {
    ApiError,
    deleteVault,
    errorText,
    isVaultLocked,
    listVault,
    revealVault,
    type VaultItem,
  } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { fmtTime } from '../lib/journals';
  import { canWrite } from '../lib/spaceAccess.svelte';

  interface Props {
    user: string;
    /** `knowledge` или GUID решения. */
    space: string;
    onexpired: () => void;
  }

  let { user, space, onexpired }: Props = $props();
  // права (M7.7 §13.6): участнику `ro` общего решения действия записи не показываются
  let writable = $derived(canWrite(user, space));

  /** Сколько показывается значение. */
  const REVEAL_MS = 30_000;
  const MASK = '••••••••••••';
  const TYPE_TEXT: Record<string, string> = {
    password: 'пароль',
    token: 'токен',
    ssh_key: 'SSH-ключ',
    connection_string: 'строка подключения',
    url: 'адрес',
    repo: 'репозиторий',
    note: 'заметка',
    host: 'хост',
    environment: 'окружение',
  };

  let items = $state<VaultItem[]>([]);
  let loading = $state(false);
  let error = $state('');
  let locked = $state<string | null>(null);
  /** Показанное значение: одно за раз. */
  let shown = $state<{ id: string; value: string } | null>(null);
  let copied = $state('');
  /** Запись, у которой «Показать» ответила «значения нет» (окружение без секрета). */
  let empty = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seq = 0;
  /** Поколение раскрытия: смена области, «Скрыть», уход — поздний ответ отбрасывается. */
  let rseq = 0;
  let destroyed = false;

  function hide() {
    rseq++;
    clearTimeout(timer);
    shown = null;
    copied = '';
    empty = '';
  }

  /** Открытые поля окружения, которые есть у записи. */
  const OPEN_FIELDS: [keyof VaultItem['data'], string][] = [
    ['purpose', 'Назначение'],
    ['address', 'Адрес'],
    ['limits', 'Ограничения'],
    ['notes', 'Заметки'],
  ];
  const openFields = (it: VaultItem) => OPEN_FIELDS.filter(([k]) => it.data[k]);

  onDestroy(() => {
    destroyed = true;
    hide();
  });

  $effect(() => {
    const u = user;
    const s = space;
    untrack(() => {
      hide();
      load(u, s);
    });
  });

  // ---- создание, правка и удаление (M7.6, решение 167) ----

  /** Окно записи: создание (`item: null`) или правка. */
  let form = $state<{ item: VaultItem | null } | null>(null);
  let notice = $state('');
  /** Запись к удалению (окно-подтверждение). */
  let removing = $state<VaultItem | null>(null);
  let removeError = $state('');

  function openForm(item: VaultItem | null) {
    notice = '';
    form = { item };
  }

  async function saved(it: VaultItem) {
    const created = !form?.item;
    form = null;
    notice = created ? `Запись «${it.title}» создана.` : `Запись «${it.title}» сохранена.`;
    await load(user, space);
  }

  async function remove() {
    const it = removing;
    if (!it) return;
    removeError = '';
    try {
      await deleteVault(user, it.id);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        onexpired();
        return;
      }
      throw new Error(errorText(e));
    }
    removing = null;
    notice = `Запись «${it.title}» удалена.`;
    await load(user, space);
  }

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    if (isVaultLocked(e)) {
      locked = e instanceof Error ? e.message : 'Vault заблокирован';
      return;
    }
    error = errorText(e);
  }

  async function load(u: string, s: string) {
    const my = ++seq;
    loading = true;
    error = '';
    locked = null;
    try {
      const r = await listVault(u, s);
      if (my === seq) {
        items = r.items;
        if (r.locked) locked = r.reason || 'Vault заблокирован';
      }
    } catch (e) {
      if (my !== seq) return;
      items = [];
      fail(e);
    } finally {
      if (my === seq) loading = false;
    }
  }

  async function reveal(it: VaultItem) {
    hide();
    const my = rseq;
    error = '';
    try {
      const value = await revealVault(user, it.id);
      // за время запроса ушли со страницы, сменили область или нажали «Скрыть»
      if (destroyed || my !== rseq) return;
      if (value === null) {
        empty = it.id;
        return;
      }
      shown = { id: it.id, value };
      timer = setTimeout(hide, REVEAL_MS);
    } catch (e) {
      if (destroyed || my !== rseq) return;
      fail(e);
    }
  }

  async function copy() {
    if (!shown) return;
    copied = (await copyText(shown.value)) ? 'Скопировано' : 'Не удалось скопировать: выделите значение вручную';
  }
</script>

<section class="journal vault">
  {#if locked !== null}
    <div class="warn locked" role="alert">
      <strong>{locked}</strong>
      <p class="small">
        Значения секретов недоступны, пока не восстановлен мастер-ключ: проверьте файл ключа или
        переменную ZAM_MASTER_KEY и перезапустите сервер.
      </p>
    </div>
  {/if}
  <div class="row bar">
    <p class="muted small">
      Значения скрыты. «Показать» раскрывает значение на {REVEAL_MS / 1000} с; каждое раскрытие
      записывается в аудит.
    </p>
    {#if writable}<button type="button" class="primary" onclick={() => openForm(null)} disabled={locked !== null}>Новая запись</button>{/if}
  </div>
  <Notice text={notice} />
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if loading}<p class="muted">Загрузка…</p>{/if}
  {#if !loading && !locked && items.length === 0 && !error}
    <p class="muted">Секретов в этой области нет.</p>
  {/if}
  <ul class="items" aria-label="Секреты">
    {#each items as it (it.id)}
      <li class="item" data-vault={it.id}>
        <div class="head">
          <strong>{it.title}</strong>
          <span class="chip">{TYPE_TEXT[it.data.type] ?? it.data.type}</span>
          <span class="muted small">ревизия {it.rev} · {fmtTime(it.updated_at)}</span>
        </div>
        {#if it.data.username || it.data.url || it.data.description}
          <div class="muted small fields">
            {#if it.data.username}пользователь <code>{it.data.username}</code>{/if}
            {#if it.data.url}· <code>{it.data.url}</code>{/if}
            {#if it.data.description}· {it.data.description}{/if}
          </div>
        {/if}
        {#if openFields(it).length}
          <dl class="open" aria-label="Открытые поля {it.title}">
            {#each openFields(it) as [k, label] (k)}
              <dt>{label}</dt><dd>{it.data[k]}</dd>
            {/each}
          </dl>
        {/if}
        <div class="row value">
          {#if shown?.id === it.id}
            <input class="secret" readonly aria-label="Значение {it.title}" value={shown.value}
              onfocus={(e) => e.currentTarget.select()} />
            <button type="button" onclick={copy}>Копировать</button>
            <button type="button" onclick={hide}>Скрыть</button>
            {#if copied}<span class="muted small" role="status">{copied}</span>{/if}
          {:else if empty === it.id}
            <span class="muted" role="status">Значение не задано: у записи окружения оно необязательно.</span>
          {:else if it.has_value === false}
            <!-- значения нет: ни маски, ни «Показать» (раскрытие пустого — лишняя запись аудита) -->
            <span class="muted no-value">Значение не задано: у записи окружения оно необязательно.</span>
          {:else}
            <code class="mask" aria-label="Значение скрыто">{MASK}</code>
            <button type="button" onclick={() => reveal(it)} disabled={locked !== null}
              title="Раскрытие записывается в аудит">Показать</button>
          {/if}
          <span class="grow"></span>
          {#if writable}
            <button type="button" onclick={() => openForm(it)} disabled={locked !== null} aria-label="Изменить {it.title}">Изменить</button>
            <button type="button" class="danger" onclick={() => ((removeError = ''), (removing = it))} disabled={locked !== null}
              aria-label="Удалить {it.title}">Удалить</button>
          {/if}
        </div>
      </li>
    {/each}
  </ul>
</section>

{#if form}
  <!-- окно — отдельным чанком по нажатию (страница Vault — в стартовом чанке) -->
  {#await import('./VaultForm.svelte') then m}
    <m.default open {user} {space} item={form.item} onsaved={saved} onclose={() => (form = null)} {onexpired} />
  {:catch}
    <p class="error" role="alert">Форма записи не загрузилась — обновите страницу.</p>
  {/await}
{/if}

<FormDialog
  open={removing !== null}
  confirm
  danger
  title="Удалить запись Vault"
  subject={removing?.title}
  description="Запись уйдёт из списка и из выдачи агенту; прежние ревизии со значением остаются в истории (их видит только администратор)."
  submit="Удалить"
  error={removeError}
  onsubmit={remove}
  onclose={() => (removing = null)}
/>

<style>
  .locked {
    margin-bottom: 12px;
  }
  .locked p {
    margin: 4px 0 0;
  }
  .items {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 8px;
  }
  .item {
    padding: 10px 14px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--panel);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px;
  }
  .chip {
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    font-size: 12px;
  }
  .value {
    margin-top: 6px;
  }
  .bar {
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .bar p {
    margin: 0;
    flex: 1 1 240px;
  }
  .grow {
    flex: 1;
  }
  .fields {
    overflow-wrap: anywhere;
  }
  .open {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 2px 12px;
    margin: 6px 0 0;
    font-size: 14px;
  }
  .open dt {
    color: var(--muted);
  }
  .open dd {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .mask {
    letter-spacing: 2px;
    color: var(--muted);
  }
  .secret {
    flex: 1;
    min-width: min(200px, 100%);
    font-family: ui-monospace, Consolas, monospace;
  }
  .small {
    font-size: 12px;
  }
</style>
