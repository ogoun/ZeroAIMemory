<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, call, errorText, listChildren, type NodeInfo, type SessionItem } from '../lib/api';
  import { listSessions } from '../lib/sessionApi';
  import FormDialog from './FormDialog.svelte';

  type Order = { id: string; session: string; sources: { id: string; rev: number }[];
    destination: string; path: string; expires_in: number; read: boolean };
  let { user, node, onclose, onexpired }: {
    user: string; node: NodeInfo; onclose: () => void; onexpired: () => void;
  } = $props();

  let sessions = $state<SessionItem[]>([]);
  let orders = $state<Order[]>([]);
  let session = $state('');
  let instruction = $state('');
  let destination = $state('knowledge');
  let path = $state('');
  let consent = $state(false);
  let busy = $state(false);
  let error = $state('');
  let issued = $state('');
  type Source = Pick<NodeInfo, 'id' | 'path' | 'current_rev'>;
  let extra = $state<Source[]>([]);
  let selected = $derived([node, ...extra]);
  let folder = $state<string | null>(null);
  let children = $state<NodeInfo[]>([]);
  let loading = $state(false);
  let solution = $derived(sessions.find(s => s.id === session)?.solution);
  const post = <T,>(body: unknown) => call<T>('POST', 'human/assignments', body, user);

  function failed(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return onexpired();
    error = e instanceof ApiError && e.status === 404
      ? 'Проверьте владельца, сеанс, версию заметки и доступ к месту сохранения.'
      : errorText(e);
  }

  async function refresh(revoke?: string) {
    if (busy) return;
    busy = true;
    error = '';
    try {
      if (revoke) await post({ action: 'revoke', id: revoke });
      const [list, active] = await Promise.all([
        listSessions({ limit: 100 }, user), post<{ assignments: Order[] }>({ action: 'list' })
      ]);
      sessions = list.items.filter(s => !s.ended_at && !s.parent_id);
      orders = active.assignments.filter(o => o.sources.some(s => s.id === node.id));
      if (!orders.some(o => o.id === issued)) issued = '';
      if (!sessions.some(s => s.id === session)) session = '';
      consent = false;
    } catch (e) {
      failed(e);
    } finally {
      busy = false;
    }
  }

  async function browse(path: string) {
    if (busy || loading || issued) return;
    loading = true;
    error = '';
    try {
      const { items } = await listChildren(user, 'human', path);
      children = items;
      folder = path;
    } catch (e) {
      failed(e);
    } finally {
      loading = false;
    }
  }

  function choose(n: Source) {
    if (busy || loading || issued || n.id === node.id) return;
    if (extra.some(s => s.id === n.id)) extra = extra.filter(s => s.id !== n.id);
    else if (selected.length < 8) extra.push({ id: n.id, path: n.path, current_rev: n.current_rev });
    consent = false;
  }

  onMount(() => { void refresh(); });

  async function submit() {
    if (issued) return onclose();
    if (busy || loading || !consent || !session || (destination !== 'knowledge' && destination !== solution)) return;
    error = '';
    const sources = selected.map(n => ({ id: n.id, rev: n.current_rev }));
    busy = true;
    try {
      const r = await post<{ id: string; expires_in: number }>({
        action: 'issue', session, sources, destination, path: path.trim(), instruction: instruction.trim()
      });
      issued = r.id;
      orders = [{ ...r, session, sources, destination, path: path.trim(), read: false }, ...orders];
      consent = false;
      instruction = '';
    } catch (e) {
      failed(e);
    } finally {
      busy = false;
    }
  }
</script>

<FormDialog open title="Поручение агенту" subject={node.path} cautious {onclose} {error} {busy}
  canSubmit={!!issued || !!(!loading && session && path.trim() && instruction.trim() && consent)}
  submit={issued ? 'Готово' : 'Разрешить один раз'} onsubmit={submit}>
  {#if !issued}
    <p>Откройте <code>bfg human</code> и сверьте сеанс. Агент получит выбранные тексты без вложений. Всего до 128 КиБ. Срок разрешения — 10 минут.</p>
    <section aria-label="Выбранные заметки" class="notes">
      <strong aria-live="polite">Заметки Human · {selected.length} из 8</strong>
      {#each selected as n (n.id)}
        <div>
          <span>{n.path} · версия {n.current_rev}</span>
          {#if n.id !== node.id}
            <button type="button" disabled={busy || loading} onclick={() => choose(n)} aria-label={'Убрать ' + n.path}>Убрать</button>
          {/if}
        </div>
      {/each}
      <button type="button" disabled={busy || loading} aria-expanded={folder !== null}
        onclick={() => folder === null ? browse('') : (folder = null)}>
        {loading ? 'Загрузка…' : folder === null ? 'Добавить заметки' : 'Свернуть список'}
      </button>
      {#if folder !== null}
        <div>
          {#if folder}
            <button type="button" disabled={busy || loading} onclick={() => browse(folder?.split('/').slice(0, -1).join('/') ?? '')}>Вверх</button>
          {/if}
          <span>Human / {folder}</span>
        </div>
        <div class="picker">
          {#each children as n (n.id)}
            {@const checked = selected.some(s => s.id === n.id)}
            <div>
              {#if n.kind === 'note'}
                <button type="button" aria-pressed={checked} disabled={busy || loading || n.id === node.id || (!checked && selected.length >= 8)}
                  onclick={() => choose(n)}>{checked ? '✓ ' : '+ '}{n.name}</button>
              {/if}
              {#if n.kind === 'folder' || n.has_children}
                <button type="button" disabled={busy || loading} onclick={() => browse(n.path)}
                  aria-label={'Открыть папку ' + n.path}>{n.kind === 'folder' ? n.name : 'Внутри'} →</button>
              {/if}
            </div>
          {:else}
            <span>В папке нет заметок</span>
          {/each}
        </div>
      {/if}
    </section>
    <label>Сеанс агента
      <select bind:value={session} required onchange={() => { consent = false; destination = 'knowledge'; }}>
        <option value="">Выберите сеанс</option>
        {#each sessions as s (s.id)}
          <option value={s.id}>{s.agent ?? 'Агент'} · {s.id}</option>
        {/each}
      </select>
    </label>
    <label>Что проанализировать и сохранить
      <textarea bind:value={instruction} oninput={() => consent = false} rows="3" maxlength="4096" required
        placeholder="Например, выпиши принятые решения без личных подробностей"></textarea>
    </label>
    <label>Куда сохранить
      <select bind:value={destination} onchange={() => consent = false}>
        <option value="knowledge">Мои знания</option>
        {#if solution}<option value={solution}>Проект сеанса · {solution}</option>{/if}
      </select>
    </label>
    <label>Путь новой заметки
      <input bind:value={path} oninput={() => consent = false} required maxlength="1024" placeholder="Решения/Итоги встречи" />
    </label>
    <label class="consent"><input type="checkbox" required bind:checked={consent} />
      Разрешаю передать текст агенту и его модели. Итог станет доступен читателям выбранного раздела, в том числе через поиск.
    </label>
  {:else}
    <p role="status">Введите номер поручения в ожидающем сеансе агента. После закрытия окна разрешение останется в силе до истечения срока или отзыва.</p>
  {/if}
  {#each orders as o (o.id)}
    <div class="order">
      <strong>{o.read ? 'Текст уже получен' : 'Ожидает чтения'}</strong>
      <code>{o.id}</code>
      <span>Заметок в поручении · {o.sources.length}</span>
      <span>{o.session} → {o.destination} / {o.path}</span>
      <button type="button" disabled={busy} onclick={() => refresh(o.id)}>{o.read ? 'Запретить сохранение' : 'Отозвать'}</button>
    </div>
  {/each}
  <button type="button" disabled={busy} onclick={() => refresh()}>Обновить сеансы и поручения</button>
</FormDialog>

<style>
  .consent { display: flex; align-items: flex-start; gap: .55rem; }
  .order { display: grid; gap: .4rem; overflow-wrap: anywhere; padding-block: .6rem; }
  .order code { user-select: all; }
  .order button { justify-self: start; }
  .notes, .picker { display: grid; gap: .45rem; min-width: 0; overflow-wrap: anywhere; }
  .notes div:not(.picker) { display: flex; align-items: center; gap: .5rem; justify-content: space-between; }
  .notes button { white-space: normal; text-align: left; min-height: 2rem; }
  .picker { overflow-y: auto; max-height: 12rem; overscroll-behavior: contain; }
  .picker button:first-child { flex: 1; }
  .picker button[aria-pressed=true] { font-weight: 700; }
  select { min-width: 0; max-width: 100%; }
</style>
