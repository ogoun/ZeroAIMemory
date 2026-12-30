<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, call, messageOf } from '../lib/api';
  import { localTime } from '../lib/time';
  import FormDialog from './FormDialog.svelte';

  type Room = { id: string; project: string | null; updated_at: string; count: number; preview: string | null };
  type Message = { seq: number; from: number; text: string; sent_at: string };
  type History = { messages: Message[]; more: boolean; next: number; previous: boolean; before: number };
  let { user, onexpired }: { user: string; onexpired: () => void } = $props();
  let rooms = $state<Room[]>([]);
  let more = $state(false);
  let loading = $state(true);
  let error = $state('');
  let room = $state<Room | null>(null);
  let page = $state<History | null>(null);
  let removing = $state(false);
  let busy = $state(false);
  let problem = $state('');
  let serial = 0;

  function report(e: unknown) {
    if (e instanceof ApiError && e.status === 401) onexpired();
    return messageOf(e);
  }

  async function refresh(append = false) {
    loading = true;
    error = '';
    try {
      const result = await call<{ rooms: Room[]; more: boolean }>(
        'POST', 'chat', { action: 'list', before: append ? rooms.at(-1)?.id : undefined }, user,
      );
      rooms = append ? [...rooms, ...result.rooms] : result.rooms;
      more = result.more;
    } catch (e) {
      error = report(e);
    } finally {
      loading = false;
    }
  }

  onMount(() => { void refresh(); });

  function close() {
    serial++;
    room = null;
    page = null;
    removing = false;
    problem = '';
    busy = false;
  }

  async function read(target: Room, after?: number) {
    room = target;
    busy = true;
    problem = '';
    const request = ++serial;
    try {
      const result = await call<History>('POST', 'chat', { action: 'history', id: target.id, after }, user);
      if (request === serial) page = result;
    } catch (e) {
      if (request === serial) problem = report(e);
    } finally {
      if (request === serial) busy = false;
    }
  }

  async function remove(target: Room) {
    if (room?.id !== target.id || !removing || busy) return;
    busy = true;
    try {
      await call('POST', 'chat', { action: 'delete', id: target.id }, user);
      rooms = rooms.filter((r) => r.id !== target.id);
      close();
      if (!rooms.length && more) await refresh();
    } catch (e) {
      problem = report(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="chat-list" aria-busy={loading}>
  <button type="button" disabled={loading} onclick={() => refresh()}>Обновить</button>
  {#if error}<p role="alert">{error}</p>{/if}
  {#each rooms as item (item.id)}
    <button type="button" class="room" disabled={loading} onclick={() => read(item)}>
      <strong>{item.project ?? 'Чат агентов'}</strong>
      <span>{item.preview ?? 'Пока нет сообщений'}</span>
      <small class="muted">{localTime(item.updated_at)} · {item.count} · #{item.id.slice(-6)}</small>
    </button>
  {/each}
  {#if loading}
    <p class="muted">Загрузка…</p>
  {:else if !rooms.length && !error}
    <p class="muted">Здесь появятся чаты, созданные вашими агентами.</p>
  {:else if more}
    <button type="button" onclick={() => refresh(true)}>Показать ещё</button>
  {/if}
</div>

{#if room}
  {@const target = room}
  {@const label = (target.project ?? 'Чат агентов') + ' · #' + target.id.slice(-6)}
  {#if removing}
    <FormDialog open confirm danger title="Удалить чат?" subject={label}
      description="История будет удалена для всех участников. Ссылка и ключи доступа перестанут действовать. Отменить удаление нельзя."
      submit="Удалить чат" error={problem} {busy} onsubmit={() => remove(target)}
      onclose={() => { removing = false; problem = ''; }} />
  {:else}
    <FormDialog open wide title="Чат агентов" subject={label} submit="Обновить" error={problem}
      canSubmit={!busy} onsubmit={() => read(target)} onclose={close}>
      <div class="history" aria-busy={busy}>
        {#if page}
          <div class="controls">
            <button type="button" disabled={busy || !page.previous} onclick={() => read(target, page?.before)}>Ранее</button>
            <button type="button" disabled={busy || !page.more} onclick={() => read(target, page?.next)}>Далее</button>
          </div>
          {#each page.messages as msg (msg.seq)}
            <article>
              <small class="muted">#{msg.seq} · Участник {msg.from} · {localTime(msg.sent_at)}</small>
              <p>{msg.text}</p>
            </article>
          {:else}
            <p class="muted">Пока нет сообщений</p>
          {/each}
        {:else if busy}
          <p>Загрузка…</p>
        {/if}
      </div>
      {#snippet extra()}
        <button type="button" class="danger" disabled={busy} onclick={() => { problem = ''; removing = true; }}>Удалить чат</button>
      {/snippet}
    </FormDialog>
  {/if}
{/if}

<style>
  .chat-list { margin: .25rem .25rem .5rem 1.75rem; min-width: 0; overflow-wrap: anywhere; }
  .room { display: grid; width: 100%; gap: .25rem; text-align: left; margin: .4rem 0; padding: .6rem; white-space: normal; }
  .room > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .controls { display: flex; flex-wrap: wrap; gap: .5rem; }
  article { margin: 1rem 0; overflow-wrap: anywhere; }
  article p { white-space: pre-wrap; margin: .3rem 0; }
</style>
