<script lang="ts">
  import { ApiError, getEntry, type Entry } from '../lib/api';
  import { href } from '../lib/router';
  import { localTime } from '../lib/time';
  import { workState } from '../lib/workJournal';
  import { sessionSnapshot } from '../lib/sessionApi';

  let { user, entry, onexpired }: { user: string; entry: Entry; onexpired: () => void } = $props();
  let attention = $state<{ session: string; at: string; approval: boolean }>();
  let stale = $state(false);
  let holder = $state<HTMLElement>();
  function sessionOf(e: Entry) {
    const claim = e.data.claimed_by as { session?: string } | undefined;
    const id = claim?.session;
    return e.status === 'in_progress' && typeof id === 'string' && /^za-[a-f0-9]{16}-[a-f0-9-]{36}$/i.test(id) ? id : '';
  }
  $effect(() => {
    const initial = sessionOf(entry), id = entry.id, owner = user, node = holder;
    attention = undefined;
    stale = false;
    if (!initial || !node) return;
    let active = true, visible = false, running = false, timer: ReturnType<typeof setTimeout>;
    async function refresh(first = false) {
      if (!active || running || !visible || document.hidden) return;
      running = true;
      try {
        const session = first ? initial : sessionOf(await getEntry(owner, id));
        if (!active) return;
        const state = session ? workState(await sessionSnapshot(session, owner), id) : undefined;
        if (!active) return;
        stale = false;
        attention = state?.waiting ? { session, at: state.at, approval: state.approval } : undefined;
        if (!session) active = false;
      } catch (e) {
        if (!active) return;
        if (e instanceof ApiError && e.status === 401) onexpired();
        if (e instanceof ApiError && (e.status === 403 || e.status === 404)) attention = undefined;
        stale = true;
      } finally {
        running = false;
        if (visible && active) timer = setTimeout(refresh, 8000);
      }
    }
    const resume = () => { clearTimeout(timer); void refresh(); };
    const observer = new IntersectionObserver(([event]) => {
      visible = event.isIntersecting;
      clearTimeout(timer);
      if (visible) void refresh(true);
    });
    observer.observe(node);
    document.addEventListener('visibilitychange', resume);
    return () => { active = false; observer.disconnect(); clearTimeout(timer); document.removeEventListener('visibilitychange', resume); };
  });
</script>

<span bind:this={holder} class="slot" role="status">
  {#if attention}
    <a href={href({ name: 'sessions', session: attention.session })} target="_blank" rel="noopener">
      {attention.approval ? 'Нужно подтверждение' : 'Нужен ответ'} · {localTime(attention.at)} ↗
      <small>{stale ? 'Связь прервана. Показан последний снимок.' : 'Открыть сеанс. Ответьте в ZeroAgent.'}</small>
    </a>
  {/if}
</span>
<style>
  .slot { display:block; min-height:1px }
  a { display:block; margin:.4rem 0; padding:.55rem .7rem; border-inline-start:4px solid #d99015;
    background:color-mix(in srgb,#d99015 14%,var(--panel)); color:var(--text); font-weight:650; border-radius:5px }
  small { display:block; font-weight:400; margin-top:.25rem }
</style>
