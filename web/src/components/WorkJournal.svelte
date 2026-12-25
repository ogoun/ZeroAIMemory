<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, spaceRef, type Space, type SessionItem, type ProxyStep } from '../lib/api';
  import { listSessions, sessionSnapshot, getSessionSteps } from '../lib/sessionApi';
  import { sessionEnd } from '../lib/sessionTree';
  import { groupWork, topSessions, workTitle, type WorkEntry } from '../lib/workJournal';
  import { localTime } from '../lib/time';
  import { href } from '../lib/router';
  import { hasFeature } from '../lib/features.svelte';

  let { project, onexpired, onclose }: { project: Space; onexpired: () => void; onclose: () => void } = $props();
  let modal: HTMLDialogElement;
  let rows = $state<WorkEntry[]>([]);
  let pending = $state<SessionItem[]>([]);
  let busy = $state(false);
  let failed = $state(false);
  let limited = $state(false);
  let groups = $derived(groupWork(rows));
  let closed = false;
  type Page = { items: ProxyStep[]; more: boolean; busy: boolean; failed: boolean };
  let pages = $state<Record<string, Page>>({});
  const pageSize = 12;

  async function more(id: string) {
    if (pages[id]?.busy || closed) return;
    pages[id] ??= { items: [], more: true, busy: false, failed: false };
    const page = pages[id];
    page.busy = true;
    page.failed = false;
    try {
      const after = page.items.at(-1)?.seq ?? 0;
      const { items } = await getSessionSteps(id, after, pageSize + 1);
      if (closed || pages[id] !== page) return;
      if (items.some((step, i) => step.agent !== 'zero-agent' || step.seq <= (i ? items[i - 1].seq : after))) {
        page.failed = true;
        return;
      }
      page.more = items.length > pageSize;
      page.items.push(...items.slice(0, pageSize));
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      else page.failed = true;
    } finally { page.busy = false; }
  }

  async function entry(session: SessionItem): Promise<WorkEntry> {
    const item: WorkEntry = { session, incomplete: false };
    const error = (e: unknown) => {
      if (e instanceof ApiError && e.status === 401) throw e;
      item.incomplete = true;
    };
    if (session.snapshot_at) {
      try { item.snap = await sessionSnapshot(session.id); } catch (e) { error(e); }
    }
    if (hasFeature('memory_proxy') && !closed) {
      try { item.first = (await getSessionSteps(session.id, 0, 1)).items[0]; } catch (e) { error(e); }
    }
    return item;
  }

  async function load(refresh: boolean) {
    if (busy) return;
    busy = true;
    failed = false;
    try {
      if (refresh) {
        const solution = spaceRef(project);
        const { items } = await listSessions({ solution, limit: 500 });
        if (closed) return;
        limited = items.length >= 500;
        pending = topSessions(items, solution);
        pages = {};
        rows = [];
      }
      for (let i = 0; i < 3 && pending.length && !closed; i++) {
        const batch = await Promise.all(pending.slice(0, 4).map(entry));
        if (closed) return;
        rows.push(...batch);
        pending.splice(0, batch.length);
      }
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) onexpired();
      else failed = true;
    } finally { busy = false; }
  }

  onMount(() => {
    modal.showModal();
    void load(true);
    return () => { closed = true; };
  });
</script>

<dialog bind:this={modal} class="panel journal" {onclose} aria-labelledby="work-heading">
  <header>
    <div><h2 id="work-heading">В работе</h2><strong>{project.name}</strong></div>
    <button type="button" disabled={busy} onclick={() => load(true)}>Обновить</button>
    <button type="button" onclick={() => modal.close()} aria-label="Закрыть">×</button>
  </header>
  <section aria-label="Журнал работы ZeroAgent" aria-busy={busy}>
    <p class="muted">Сеансы сгруппированы по диалогам. Открытие журнала не запускает команды.</p>
    {#if failed}<p class="error" role="alert">Не удалось загрузить список сеансов.</p>{/if}
    {#if !failed && !busy && !groups.length}<p>Нет сеансов ZeroAgent в этой выборке.</p>{/if}
    {#each groups as group (group[0].session.id)}
      {@const current = group[0].session}
      <details>
        <summary>
          <strong>{workTitle(group)}</strong>
          <span class="muted">{localTime(current.last_seen_at)} · {group.length}</span>
        </summary>
        {#each group as item (item.session.id)}
          {@const s = item.session}
          {@const end = sessionEnd(s)}
          <article>
            <div class="row"><time datetime={s.last_seen_at}>{localTime(s.last_seen_at)}</time>
              <span class="tag">{end === 'ended' ? 'Сеанс закрыт' : end === 'silent' ? 'Нет свежих событий' : 'Сеанс открыт'}</span>
              {#if item.snap?.status === 'partial'}<span class="tag">Снимок неполный</span>{/if}
            </div>
            {#if item.incomplete}<p class="error">История недоступна</p>{/if}
            {#if item.snap?.data.compact_summary}
              <p>{item.snap.data.compact_summary}</p>
            {:else if item.first?.prompt || item.snap?.data.prompts.length}
              <p>{item.first?.prompt ?? item.snap?.data.prompts.join('\n')}</p>
            {:else if !item.incomplete}<p class="muted">Ожидается первая запись</p>{/if}
            {#if item.first}
              {@const page = pages[s.id]}
              <details class="transcript" ontoggle={(e) => { if (e.currentTarget.open && !pages[s.id]) void more(s.id); }}>
                <summary>Диалог и действия</summary>
                {#each page?.items ?? [] as step (step.seq)}
                  <div class="turn">
                    <small>#{step.seq} · {localTime(step.started_at)}{step.partial ? ' · неполный' : ''}</small>
                    {#if step.prompt}<p class="question">{step.prompt}</p>{/if}
                    {#each step.calls as call}
                      <p class:error={call.is_error}><code>{call.name}</code> · {call.result_head}</p>
                    {/each}
                    {#if step.answer}<p>{step.answer}</p>{/if}
                  </div>
                {/each}
                {#if page?.failed}<p role="alert" class="error">История недоступна</p>{/if}
                {#if page?.busy}<p role="status">Загрузка…</p>
                {:else if page?.more}<button type="button" onclick={() => more(s.id)}>Ещё шаги</button>{/if}
              </details>
            {/if}
            <a href={href({ name: 'sessions', session: s.id })} target="_blank" rel="noopener"><span>Открыть журнал сеанса</span> ↗</a>
            <small class="muted">{s.id}</small>
          </article>
        {/each}
      </details>
    {/each}
    {#if busy}<p role="status">Загрузка…</p>
    {:else if pending.length}<button type="button" onclick={() => load(false)}>Показать ещё</button>{/if}
    {#if limited}<p class="muted">Показаны только последние 500 сеансов проекта.</p>{/if}
  </section>
</dialog>

<style>
  dialog::backdrop { background: rgb(0 0 0 / 0.5); }
  dialog.journal[open] {
    color: var(--text); width: min(800px, 94vw); height: min(820px, 88dvh);
    display: grid; grid-template-rows: auto minmax(0,1fr); grid-template-columns: minmax(0,1fr);
    padding: 0; overflow: hidden; overflow-wrap: anywhere;
  }
  header,.row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  header { padding: 14px 18px; border-bottom: 1px solid var(--border); }
  header div { flex: 1; min-width: 100px; }
  h2 { margin: 0 0 4px; font-size: 1.15rem; }
  section { overflow-y: auto; overscroll-behavior: contain; padding: 0 18px 20px; }
  details { margin-bottom: 10px; border: 1px solid var(--border); border-radius: 10px; }
  summary { padding: 12px; cursor: pointer; }
  summary span,small { display: block; margin-top: 6px; font-size: .82rem; }
  article { padding: 14px; border-top: 1px solid var(--border); }
  article p { white-space: pre-wrap; max-height: 36dvh; overflow: auto; line-height: 1.55; }
  .row { font-size: .88rem; }
  .turn { padding: 4px 12px; border-top: 1px solid var(--border); }
  .turn p { margin: 8px 0; }
  .question { padding: 8px 12px; background: var(--chip); border-radius: 8px; }
  .transcript button { margin: 8px; }
  @media (max-width: 419px) { header { padding: 10px; gap: 6px; } section { padding: 0 10px 12px; } }
</style>
