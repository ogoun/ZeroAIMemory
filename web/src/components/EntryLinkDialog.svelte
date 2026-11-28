<script lang="ts">
  // «Связать с записью…» (M7.7, спецификация §13.3, решения 188, 189): окно формы (`FormDialog`,
  // образец M7.3 §6.14) — поиск записей по заголовку и тексту во всех ваших пространствах (у каждой
  // найденной — проект по имени: решение, Knowledge), готовые подсказки (записи с теми же файлами,
  // связанные, названные исполнителем) и тип связи простыми словами: «эта запись <связана с /
  // уточняет / опровергает …> выбранной». Явная связь — `POST /edges` от имени человека; удалить её
  // можно во вкладке «Связи» карточки записи. Общее для карточки записи Insights и «Предложений».
  import FormDialog from './FormDialog.svelte';
  import { ApiError, createEdge, errorText, listSpaces, searchRecords, type SearchItem } from '../lib/api';
  import { LINK_TYPES, edgeRef, kindNoun, linkTypeText, whyText, type LinkSuggestion } from '../lib/recordTools';
  import { spaceLabel } from '../lib/spaceNames';

  interface Props {
    user: string;
    /** Запись-источник связи (`ref` — `i:<id>` / `t:<id>`); `null` — окно закрыто. */
    source: { ref: string; title: string } | null;
    open: boolean;
    /** Готовые подсказки (карточка уборки). */
    suggestions?: LinkSuggestion[];
    /** Выбрано при открытии: запись и тип (одним щелчком из подсказки). */
    preset?: { ref: string; type: string } | null;
    refocus?: () => Element | null | undefined;
    onclose: () => void;
    /** Связь создана: итог строкой. */
    ondone: (notice: string) => void;
    onexpired: () => void;
  }

  let { user, source, open, suggestions = [], preset = null, refocus, onclose, ondone, onexpired }: Props = $props();

  type Choice = { ref: string; title: string; space: string; kind?: string | null; insight_kind?: string | null; why?: string };

  let query = $state('');
  let found = $state<Choice[]>([]);
  let searching = $state(false);
  let searchError = $state('');
  let chosen = $state('');
  let type = $state('relates_to');
  let opened = false;
  let spaces: string[] | null = null;
  let seq = 0;

  $effect(() => {
    if (open && source && !opened) {
      opened = true;
      query = '';
      found = [];
      searchError = '';
      chosen = preset?.ref ?? '';
      type = preset?.type ?? 'relates_to';
    } else if (!open) opened = false;
  });

  /** Подсказки и найденное — один список выбора, без повторов и без самой записи. */
  let options = $derived.by((): Choice[] => {
    const out: Choice[] = [];
    const add = (p: Choice) => {
      if (p.ref !== source?.ref && !out.some((x) => x.ref === p.ref)) out.push(p);
    };
    for (const s of suggestions) add({ ref: s.ref, title: s.title, space: s.space, kind: s.kind, insight_kind: s.insight_kind, why: whyText(s.why) });
    for (const f of found) add(f);
    return out;
  });

  const refOf = (x: SearchItem): string => `${x.kind === 'term' ? 't' : 'i'}:${x.entry_id}`;

  async function find() {
    const q = query.trim();
    if (q.length < 2) {
      searchError = 'Наберите хотя бы два символа.';
      return;
    }
    const my = ++seq;
    searching = true;
    searchError = '';
    try {
      spaces ??= (await listSpaces(user)).spaces.map((s) => s.id);
      const items = await searchRecords(user, q, spaces);
      if (my !== seq) return;
      found = items.map((x) => ({
        ref: refOf(x),
        title: x.title ?? x.path,
        space: spaceLabel(x.space),
        kind: x.kind,
        insight_kind: x.insight_kind,
      }));
      if (!found.length) searchError = 'Ничего не нашлось — уточните слова.';
    } catch (e) {
      if (my !== seq) return;
      if (e instanceof ApiError && e.status === 401) return onexpired();
      searchError = errorText(e);
    } finally {
      if (my === seq) searching = false;
    }
  }

  async function submit() {
    const s = source;
    if (!s) return;
    if (!chosen) throw new Error('Выберите запись, с которой связать.');
    const target = options.find((o) => o.ref === chosen);
    try {
      await createEdge(user, edgeRef(s.ref), type, edgeRef(chosen));
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        onexpired();
        return;
      }
      throw new Error(errorText(e));
    }
    ondone(`Связано: «${s.title}» ${linkTypeText(type)} «${target?.title ?? chosen}».`);
  }

  const typeHint = $derived(LINK_TYPES.find((t) => t.type === type)?.hint ?? '');
</script>

<FormDialog
  {open}
  title="Связать с записью"
  subject={source?.title}
  description="Явная связь видна в «Связях» обеих записей и в графе; удалить её можно там же."
  submit="Связать"
  wide
  {refocus}
  dirty={() => open && (chosen !== (preset?.ref ?? '') || query.trim() !== '')}
  onsubmit={submit}
  {onclose}
>
  <div class="row find" role="search">
    <label class="grow">
      Найти запись
      <input
        bind:value={query}
        placeholder="слова из заголовка или текста"
        data-autofocus={preset ? undefined : ''}
        onkeydown={(e) => {
          // Enter в поиске — искать, а не отправить окно
          if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey) {
            e.preventDefault();
            void find();
          }
        }}
      />
    </label>
    <button type="button" onclick={find} aria-busy={searching}>Найти</button>
  </div>
  {#if searchError}<p class="muted small" role="status">{searchError}</p>{/if}
  {#if options.length}
    <fieldset class="options">
      <legend>С какой записью</legend>
      {#each options as o (o.ref)}
        <label class="opt">
          <input type="radio" bind:group={chosen} value={o.ref} data-autofocus={preset?.ref === o.ref ? '' : undefined} />
          <span class="o-title">{o.title}</span>
          <span class="muted small">{[o.space, kindNoun(o), o.ref].filter(Boolean).join(' · ')}{o.why ? ` — ${o.why}` : ''}</span>
        </label>
      {/each}
    </fieldset>
  {:else if !searchError}
    <p class="muted small">Найдите запись по словам из её заголовка или текста — поиск идёт во всех ваших пространствах.</p>
  {/if}
  <label>
    Тип связи: эта запись …
    <select bind:value={type} aria-label="Тип связи">
      {#each LINK_TYPES as t (t.type)}<option value={t.type}>{t.label}</option>{/each}
    </select>
  </label>
  {#if typeHint}<p class="muted small">{typeHint}</p>{/if}
</FormDialog>

<style>
  .find {
    align-items: end;
    gap: 8px;
  }
  .grow {
    flex: 1 1 220px;
  }
  .options {
    display: grid;
    gap: 6px;
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  .options legend {
    margin-bottom: 4px;
  }
  .opt {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 0 8px;
    align-items: baseline;
    overflow-wrap: anywhere;
  }
  .opt .muted {
    grid-column: 2;
  }
  .o-title {
    font-weight: 500;
  }
  .small {
    font-size: 12px;
  }
</style>
