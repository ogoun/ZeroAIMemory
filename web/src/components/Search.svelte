<script lang="ts">
  // Глобальный поиск (Ctrl+K): POST /search по всем пространствам пользователя
  // (Human — для администратора), подсветка совпадений текстовыми узлами и <mark>,
  // метки каналов (`vector`, `fts`), строка деградации и предупреждения сервера (в том числе
  // о доступе к чужим решениям), переход к заметке и разделу. Записи журналов (insight,
  // changelog, release, report…) — карточками с видом, статусом и надёжностью; переход — в журнал
  // (отчёт — на его страницу `#/u/…/j/reports/<id>`).
  // Фрагменты вложений (M5) — карточками файла с местом в документе; переход — в просмотрщик
  // вложения к этому месту (`locator`: страница, лист и диапазон, слайд, абзац).
  import { Dialog } from 'bits-ui';
  import { untrack } from 'svelte';
  import CertaintyBadge from './CertaintyBadge.svelte';
  import { spaceLabel } from '../lib/spaceNames';
  import { ApiError, getOutline, listSpaces, messageOf, search, spaceRef, type SearchItem } from '../lib/api';
  import { reasonText, warningText } from '../lib/indexing';
  import { JOURNAL_OF_KIND, entryStatusText } from '../lib/journals';
  import { staleText } from '../lib/fileRefs';
  import { snippetParts } from '../lib/snippet';
  import { go } from '../lib/router';

  let {
    open = $bindable(), onask,
    user,
    onexpired,
  }: { onask?:(question:string)=>void; open: boolean; user: string; onexpired: () => void } = $props();

  const DEBOUNCE_MS = 200;
  const SOURCE_TITLE: Record<string, string> = {
    vector: 'Найдено векторным (смысловым) поиском',
    fts: 'Найдено полнотекстовым поиском',
    trigram: 'Найдено поиском по подстроке',
  };

  let query = $state('');
  let items = $state<SearchItem[]>([]);
  let active = $state(0);
  let error = $state('');
  let busy = $state(false);
  let searched = $state(false);
  /** Векторный канал выключен: причина по-русски, иначе `null`. */
  let degraded = $state<string | null>(null);
  let warnings = $state<string[]>([]);
  let field = $state<HTMLInputElement | null>(null);

  let seq = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Поиск назначен (debounce ещё идёт). */
  let pending = false;
  /** Последний запущенный поиск. */
  let inflight: Promise<void> = Promise.resolve();
  /** Пространства пользователя (id): читаются при первом поиске после открытия окна — новый
   * доступ или проект попадает в область со следующего открытия (аудит A31). */
  let spaces: { user: string; ids: string[] } | null = null;
  /** Отмена запроса прежнего поиска: сервер не считает устаревшую выдачу (аудит A31). */
  let ctl: AbortController | null = null;

  // Новое открытие — свежая выдача по прежнему запросу и свежий список пространств;
  // закрытие — отмена запроса в пути.
  $effect(() => {
    if (open) {
      untrack(() => {
        spaces = null;
        schedule(0);
      });
    } else {
      // закрытие: и назначенный (debounce), и идущий поиск устарели (аудит 2, B15)
      untrack(() => {
        clearTimeout(timer);
        pending = false;
        invalidate();
      });
    }
  });

  function oninput() {
    schedule(DEBOUNCE_MS);
  }

  function schedule(delay: number) {
    clearTimeout(timer);
    pending = true;
    // новый ввод сразу делает прежний поиск устаревшим: его ответ не станет текущим и не
    // пройдёт проверку Enter, пока идёт debounce (аудит 2, B15)
    invalidate();
    timer = setTimeout(start, delay);
  }

  /** Прежний поиск устарел: новое поколение, его запрос отменяется. */
  function invalidate() {
    seq++;
    ctl?.abort();
    ctl = null;
  }

  function start() {
    clearTimeout(timer);
    pending = false;
    inflight = run();
  }

  /** Enter: выдача строго по введённому запросу (debounce не дожидается). */
  async function enter() {
    if (pending) start();
    const my = seq;
    await inflight;
    // за время ожидания запрос изменили — Enter относится к устаревшему
    if (my !== seq) return;
    void choose(items[active]);
  }

  async function run() {
    const my = ++seq;
    const qtext = query.trim();
    ctl?.abort();
    ctl = null;
    error = '';
    if (!qtext) {
      items = [];
      searched = false;
      degraded = null;
      warnings = [];
      busy = false;
      return;
    }
    busy = true;
    const c = (ctl = new AbortController());
    try {
      // пользователь — на момент запроса: ответ помечается тем, для кого он запрошен (B15)
      const who = user;
      let ids = spaces?.user === who ? spaces.ids : null;
      if (!ids) {
        ids = (await listSpaces(who)).spaces.map(spaceRef);
        spaces = { user: who, ids };
      }
      if (my !== seq) return;
      const r = await search(user, qtext, ids, c.signal);
      if (my !== seq) return;
      items = r.items;
      degraded = r.degraded ? reasonText(r.degraded_reason, r.degraded_text) : null;
      warnings = r.warnings ?? [];
      active = 0;
      searched = true;
    } catch (e) {
      if (my !== seq) return;
      if (e instanceof ApiError && e.status === 401) {
        open = false;
        return onexpired();
      }
      // прежняя выдача к новому запросу не относится: Enter не откроет чужую карточку (аудит A30)
      items = [];
      searched = false;
      if (c.signal.aborted) return;
      error = messageOf(e);
    } finally {
      if (my === seq) busy = false;
    }
  }

  /** Якорь раздела по `heading_path` (оглавление сервера: точный путь, иначе последний
   * заголовок). */
  async function anchorFor(it: SearchItem): Promise<string | null> {
    if (!it.heading_path || !it.node_id) return null;
    try {
      const toc = await getOutline(user, it.node_id);
      const segs = it.heading_path.split(' > ');
      const exact = toc.find((t) => t.path.join(' > ') === it.heading_path);
      const last = segs[segs.length - 1];
      const hit = exact ?? toc.find((t) => t.title === last);
      return hit ? encodeURIComponent(`h-${hit.anchor}`) : null;
    } catch {
      // без оглавления — просто документ
      return null;
    }
  }

  async function choose(it: SearchItem | undefined) {
    if (!it || !it.space) return;
    const space = spaceRef(it.space);
    if (it.entry_id) {
      open = false;
      go({ name: 'journal', user, space, journal: JOURNAL_OF_KIND[it.kind ?? ''] ?? 'insights', entry: it.entry_id });
      return;
    }
    if (!it.node_id) return;
    if (it.kind === 'attachment' && it.blob_sha256 && it.file) {
      open = false;
      go({
        name: 'attachment',
        user,
        space,
        node: it.node_id,
        sha: it.blob_sha256,
        file: it.file,
        locator: it.locator ?? null,
      });
      return;
    }
    const anchor = await anchorFor(it);
    open = false;
    go({ name: 'node', user, space, node: it.node_id, anchor });
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (items.length) active = (active + 1) % items.length;
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (items.length) active = (active - 1 + items.length) % items.length;
    } else if (e.key === 'Enter') {
      e.preventDefault();
      void enter();
    }
  }

  // Активный элемент — в видимой части списка.
  $effect(() => {
    const i = active;
    if (open && items.length) document.getElementById(`search-opt-${i}`)?.scrollIntoView({ block: 'nearest' });
  });
</script>

<Dialog.Root bind:open>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content
      class="panel dialog search"
      onOpenAutoFocus={(e) => {
        if (field) {
          e.preventDefault();
          field.focus();
          field.select();
        }
      }}
    >
      <Dialog.Title class="sr-title">Поиск по заметкам</Dialog.Title>
      {#if onask}<button type="button" class="ask" onclick={()=>{open=false;onask?.(query)}}>Задать вопрос по всей памяти ↗</button>{/if}
      <div class="qrow">
        <input
          bind:this={field}
          bind:value={query}
          {oninput}
          {onkeydown}
          class="q"
          type="search"
          placeholder="Поиск по заметкам…"
          aria-label="Поиск по заметкам"
          role="combobox"
          aria-expanded={items.length > 0}
          aria-controls="search-results"
          aria-activedescendant={items.length ? `search-opt-${active}` : undefined}
          autocomplete="off"
        />
        <!-- на телефоне поиск — во весь экран: закрыть без Esc и без фона (§5.1 п. 7) -->
        <Dialog.Close type="button" class="search-close" aria-label="Закрыть поиск">×</Dialog.Close>
      </div>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if searched && query.trim() && (degraded !== null || warnings.length)}
        <div class="notices" role="status">
          {#if degraded !== null}
            <p class="warn degraded">
              Векторный поиск недоступен: {degraded} — показаны результаты полнотекстового поиска
            </p>
          {/if}
          {#each warnings as w, i (i)}<p class="warn">Предупреждение: {warningText(w)}</p>{/each}
        </div>
      {/if}
      {#if items.length}
        <ul id="search-results" class="results" role="listbox" aria-label="Результаты поиска">
          {#each items as it, i (`${it.id ?? it.node_id ?? it.entry_id}:${i}`)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <li
              id={`search-opt-${i}`}
              role="option"
              aria-selected={i === active}
              class:active={i === active}
              onclick={() => choose(it)}
              onmousemove={() => (active = i)}
            >
              {#if it.entry_id}
                <div class="where entry-card">
                  <span class="ekind">{it.kind === 'report' ? 'отчёт' : it.kind === 'idea' ? 'идея' : it.kind}{it.insight_kind ? `/${it.insight_kind}` : ''}</span>
                  <span class="space">{spaceLabel(it.space) || '?'}</span>
                  <span class="etitle">{it.title ?? ''}</span>
                  {#if it.status}<span class="estatus">{entryStatusText(it.kind, it.status)}</span>{/if}
                  <CertaintyBadge value={it.certainty} />
                  {#if it.stale_refs?.length}<span class="stale" title={staleText(it.stale_refs)}>{staleText(it.stale_refs)}</span>{/if}
                  {#each it.sources ?? [] as src (src)}<span class="src" title={SOURCE_TITLE[src] ?? src}>{src}</span>{/each}
                </div>
              {:else if it.kind === 'attachment'}
                <div class="where entry-card att-card">
                  <span class="ekind">файл</span>
                  <span class="etitle">{it.file ?? ''}</span>
                  {#if it.locator_text}<span class="loc">{it.locator_text}</span>{/if}
                  <span>в <span class="space">{spaceLabel(it.space) || '?'}</span>{` / ${it.path}`}</span>
                  {#if it.heading_path}<span class="section">{`› ${it.heading_path}`}</span>{/if}
                  {#each it.sources ?? [] as src (src)}<span class="src" title={SOURCE_TITLE[src] ?? src}>{src}</span>{/each}
                </div>
              {:else}
                <div class="where">
                  <span class="space">{spaceLabel(it.space) || '?'}</span>{` / ${it.path}`}{#if it.heading_path}<span class="section">{` › ${it.heading_path}`}</span>{/if}
                  <CertaintyBadge value={it.certainty} />
                  {#if it.stale_refs?.length}<span class="stale" title={staleText(it.stale_refs)}>{staleText(it.stale_refs)}</span>{/if}
                  {#each it.sources ?? [] as src (src)}<span class="src" title={SOURCE_TITLE[src] ?? src}>{src}</span>{/each}
                </div>
              {/if}
              <div class="snippet">
                {#each snippetParts(it.snippet ?? '') as p, j (j)}{#if p.m}<mark>{p.t}</mark>{:else}{p.t}{/if}{/each}
              </div>
            </li>
          {/each}
        </ul>
      {:else if searched && !busy && query.trim()}
        <p class="muted empty">Ничего не найдено.</p>
      {/if}
      <p class="muted hint">↑ ↓ — выбор, Enter — открыть, Esc — закрыть</p>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  :global(.dialog.search) {
    top: 12vh;
    transform: translateX(-50%);
    width: min(680px, 94vw);
    padding: 12px;
  }
  :global(.sr-title) {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .qrow {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .q {
    flex: 1;
    min-width: 0;
    width: 100%;
    font-size: 16px;
    padding: 8px 12px;
  }
  :global(.search-close) {
    display: none;
    flex: none;
    font-size: 22px;
    line-height: 1;
    padding: 4px 10px;
  }
  .results {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    max-height: 60vh;
    overflow: auto;
  }
  .results li {
    padding: 8px 10px;
    border-radius: 6px;
    cursor: pointer;
  }
  .results li.active {
    background: var(--selected);
  }
  .where {
    font-size: 13px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .space {
    color: var(--text);
    font-weight: 500;
  }
  .entry-card {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .ekind {
    font: 11px/16px ui-monospace, Consolas, monospace;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--selected);
    color: var(--text);
  }
  .etitle {
    color: var(--text);
  }
  .estatus {
    font-size: 12px;
  }
  .loc {
    padding: 0 6px;
    border-radius: 8px;
    background: var(--selected);
    color: var(--text);
    font-size: 12px;
  }
  .snippet {
    margin-top: 2px;
    font-size: 14px;
    overflow-wrap: anywhere;
  }
  .snippet mark {
    background: var(--flash);
    color: inherit;
    border-radius: 2px;
  }
  .notices {
    display: grid;
    gap: 4px;
    margin-top: 8px;
  }
  .notices p {
    margin: 0;
    font-size: 13px;
  }
  .src {
    display: inline-block;
    margin-left: 6px;
    padding: 0 5px;
    font: 11px/16px ui-monospace, Consolas, monospace;
    border-radius: 4px;
    background: var(--chip);
    color: var(--muted);
    vertical-align: 1px;
  }
  .stale {
    padding: 0 6px;
    border-radius: 8px;
    background: var(--warn-bg);
    color: var(--warn-text);
    font-size: 12px;
  }
  .empty {
    margin: 12px 4px 4px;
  }
  .hint {
    margin: 8px 4px 0;
    font-size: 12px;
  }
  /* телефон: поиск во весь экран, результаты прокручиваются внутри */
  @media (max-width: 719px), (pointer: coarse) and (max-height: 540px) {
    :global(.dialog.search) {
      inset: var(--visual-top, 0px) 0 auto;
      transform: none;
      width: 100%;
      height: var(--app-h);
      max-height: none;
      display: flex;
      flex-direction: column;
      overflow: hidden;
      border: 0;
      border-radius: 0;
      padding: calc(12px + var(--safe-top)) max(12px, var(--safe-right)) calc(12px + var(--safe-bottom))
        max(12px, var(--safe-left));
    }
    :global(.search-close) {
      display: inline-grid;
      place-items: center;
    }
    .qrow {
      flex: none;
    }
    .hint {
      display: none;
    }
    .notices, .error {
      max-height: calc(var(--app-h) * 0.25);
      overflow: auto;
      overflow-wrap: anywhere;
    }
    .results {
      flex: 1;
      min-height: 0;
      max-height: none;
      overscroll-behavior: contain;
      overflow-wrap: anywhere;
    }
  }
</style>
