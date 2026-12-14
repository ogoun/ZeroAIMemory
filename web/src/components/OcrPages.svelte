<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, attachmentPage, attachmentPages, errorText, type OcrPage } from '../lib/api';

  let {
    user,
    space,
    doc,
    current = null,
    onpage,
    onexpired,
  }: {
    user: string;
    space: string;
    doc: string;
    current?: number | null;
    onpage?: (page: number) => void;
    onexpired: () => void;
  } = $props();

  let pages = $state<OcrPage[]>([]);
  let selected = $state<OcrPage | null>(null);
  let error = $state('');
  let loading = $state(false);
  let seq = 0;

  async function load() {
    if (loading) return;
    loading = true;
    const my = ++seq;
    try {
      const result = await attachmentPages(user, space, doc);
      if (my !== seq) return;
      pages = result.pages;
      error = '';
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      if (my === seq) error = errorText(e);
    } finally {
      loading = false;
    }
  }

  async function open(no: number) {
    onpage?.(no);
    const old = pages.find((p) => p.page === no);
    if (old?.source !== 'ocr') {
      selected = old ?? null;
      return;
    }
    try {
      selected = await attachmentPage(user, space, doc, no);
      error = '';
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      error = errorText(e);
    }
  }

  function label(page: OcrPage): string {
    if (page.source === 'text') return `${page.page}: текст`;
    if (page.state === 'pending') return `${page.page}: ждёт`;
    if (page.state === 'failed') return `${page.page}: ошибка`;
    if (page.state === 'empty') return `${page.page}: пусто`;
    return `${page.page}: OCR ${Math.round((page.confidence ?? 0) * 100)} %`;
  }

  onMount(() => {
    void load();
    const timer = setInterval(() => {
      if (pages.some((p) => p.state === 'pending')) void load();
    }, 5000);
    return () => clearInterval(timer);
  });
</script>

{#if pages.length}
  <nav class="ocr-pages" aria-label="Страницы и распознавание">
    {#each pages as page (page.page)}
      <button
        type="button"
        class:active={current === page.page}
        class:failed={page.state === 'failed'}
        title={page.reason ?? label(page)}
        aria-pressed={current === page.page}
        onclick={() => void open(page.page)}>{label(page)}</button>
    {/each}
  </nav>
  {#if selected?.source === 'ocr' && selected.text}
    <section class="ocr-text">
      <p class="muted">Распознано автоматически, возможны ошибки.</p>
      <pre>{selected.text}</pre>
    </section>
  {:else if selected?.state === 'failed'}
    <p class="error" role="alert">Страница {selected.page}: {selected.reason ?? 'ошибка OCR'}</p>
  {/if}
{/if}
{#if error}<p class="error" role="alert">{error}</p>{/if}

<style>
  .ocr-pages {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    margin: 8px 0;
  }
  .ocr-pages button {
    min-height: 32px;
    padding: 3px 8px;
    font-size: 12px;
  }
  .ocr-pages button.active {
    outline: 2px solid var(--accent);
  }
  .ocr-pages button.failed {
    color: var(--danger);
  }
  .ocr-text {
    margin: 8px 0;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .ocr-text p {
    margin: 0 0 8px;
    font-size: 12px;
  }
  .ocr-text pre {
    max-height: 320px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
