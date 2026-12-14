<script lang="ts">
  import { Dialog } from 'bits-ui';
  import { onDestroy } from 'svelte';
  import { ApiError, messageOf, uploadBlob } from '../lib/api';
  import {
    attachRecognizeOriginal,
    cancelRecognizeJob,
    recognizeBlob,
    recognizeJob,
    recognizeMarkdown,
    retryRecognizeJob,
    type RecognizeJob,
  } from '../lib/recognizeApi';

  interface Props {
    user: string;
    space: string;
    node: string;
    oninsert: (text: string, pos: number | null) => number;
    onrecognized: (marker: string, markdown: string, rev: number | null) => void;
    onerror: (message: string) => void;
    onexpired: () => void;
  }

  interface Item {
    key: number;
    file: File;
    pos: number | null;
    recognize: boolean;
    keepOriginal: boolean;
    state: 'selected' | 'uploading' | 'working' | 'done' | 'failed' | 'cancelled';
    sent: number;
    job: RecognizeJob | null;
    error: string;
  }

  let { user, space, node, oninsert, onrecognized, onerror, onexpired }: Props = $props();
  let open = $state(false);
  let items = $state<Item[]>([]);
  let nextKey = 1;
  let input = $state<HTMLInputElement | null>(null);
  let pollTimer: ReturnType<typeof setTimeout> | undefined;
  let polling = false;

  const canRecognize = (file: File) => !/^(audio|video)\//i.test(file.type);
  const size = (n: number) => (n < 1024 * 1024 ? `${Math.ceil(n / 1024)} КБ` : `${(n / 1024 / 1024).toFixed(1)} МБ`);

  export function show(files: File[], pos: number | null) {
    const added = files.map((file) => ({
      key: nextKey++,
      file,
      pos,
      recognize: canRecognize(file),
      keepOriginal: false,
      state: 'selected' as const,
      sent: 0,
      job: null,
      error: '',
    }));
    items = [...items.filter((i) => i.state !== 'done' && i.state !== 'cancelled'), ...added];
    if (added.length) open = true;
  }

  function addFiles(e: Event) {
    const el = e.currentTarget as HTMLInputElement;
    show([...(el.files ?? [])], null);
    el.value = '';
  }

  function expired(e: unknown): boolean {
    if (e instanceof ApiError && e.status === 401) {
      onexpired();
      return true;
    }
    return false;
  }

  function link(file: File, url: string, mime: string): string {
    const alt = file.name.replace(/[\\[\]]/g, '\\$&');
    return `${/^(image|video|audio)\//i.test(mime) ? '!' : ''}[${alt}](${url})`;
  }

  async function start(item: Item) {
    if (item.state !== 'selected' && item.state !== 'failed') return;
    item.error = '';
    item.sent = 0;
    if (!item.recognize) {
      item.state = 'uploading';
      try {
        const b = await uploadBlob(user, node, item.file);
        oninsert(link(item.file, b.link, b.mime), item.pos);
        item.state = 'done';
      } catch (e) {
        if (expired(e)) return;
        item.state = 'failed';
        item.error = messageOf(e);
        onerror(`Файл «${item.file.name}» не загружен: ${messageOf(e)}`);
      }
      return;
    }
    item.state = 'uploading';
    try {
      item.job = await recognizeBlob(user, node, item.file, item.keepOriginal, (sent) => (item.sent = sent));
      item.state = 'working';
      oninsert(item.job.marker, item.pos);
      schedulePoll();
    } catch (e) {
      if (expired(e)) return;
      item.state = 'failed';
      item.error = messageOf(e);
    }
  }

  function startAll() {
    for (const item of items) {
      if (item.state === 'selected') void start(item);
    }
  }

  function schedulePoll() {
    clearTimeout(pollTimer);
    pollTimer = setTimeout(poll, 500);
  }

  async function poll() {
    if (polling) return;
    polling = true;
    try {
      let active = false;
      for (const item of items) {
        const old = item.job;
        if (!old || item.state !== 'working') continue;
        try {
          const job = await recognizeJob(user, space, old.id);
          item.job = job;
          if (job.state === 'queued' || job.state === 'running') {
            active = true;
            continue;
          }
          if (job.state === 'inserted' || job.state === 'ready' || job.state === 'taken') {
            const result = await recognizeMarkdown(user, space, job.id);
            onrecognized(job.marker, result.markdown.trim(), job.rev_inserted);
            item.state = 'done';
          } else if (job.state === 'failed') {
            item.state = 'failed';
            item.error = job.reason ?? 'распознавание не удалось';
          } else if (job.state === 'cancelled') {
            item.state = 'cancelled';
          }
        } catch (e) {
          if (expired(e)) return;
          item.error = messageOf(e);
          active = true;
        }
      }
      if (active) schedulePoll();
    } finally {
      polling = false;
    }
  }

  async function cancel(item: Item) {
    if (!item.job) return;
    try {
      await cancelRecognizeJob(user, space, item.job.id);
      item.state = 'cancelled';
      onrecognized(item.job.marker, '', null);
    } catch (e) {
      if (!expired(e)) item.error = messageOf(e);
    }
  }

  async function retry(item: Item) {
    if (!item.job) {
      item.state = 'selected';
      await start(item);
      return;
    }
    try {
      await retryRecognizeJob(user, space, item.job.id);
      item.state = 'working';
      item.error = '';
      schedulePoll();
    } catch (e) {
      if (!expired(e)) item.error = messageOf(e);
    }
  }

  async function attachOriginal(item: Item) {
    if (!item.job) return;
    try {
      await attachRecognizeOriginal(user, space, item.job.id);
      item.job.keep_original = true;
    } catch (e) {
      if (!expired(e)) item.error = messageOf(e);
    }
  }

  function remove(item: Item) {
    items = items.filter((i) => i.key !== item.key);
  }

  onDestroy(() => clearTimeout(pollTimer));
</script>

<Dialog.Root bind:open>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="panel dialog attach-dialog">
      <Dialog.Title>Прикрепить файлы</Dialog.Title>
      <Dialog.Description class="muted">
        Обычное вложение сохраняет файл. Распознавание добавляет в заметку извлечённый текст; задание
        продолжится и после закрытия окна.
      </Dialog.Description>
      <input class="file" type="file" multiple bind:this={input} onchange={addFiles} tabindex="-1" aria-hidden="true" />
      <div class="attach-items">
        {#each items as item (item.key)}
          <div class="attach-item">
            <div class="attach-head">
              <strong>{item.file.name}</strong>
              <span class="muted">{size(item.file.size)}</span>
            </div>
            {#if item.state === 'selected'}
              <label class="row">
                <input type="checkbox" bind:checked={item.recognize} disabled={!canRecognize(item.file)} />
                Распознать текст
              </label>
              {#if item.recognize}
                <label class="row">
                  <input type="checkbox" bind:checked={item.keepOriginal} /> Сохранить оригинал во вложениях
                </label>
              {/if}
            {:else if item.state === 'uploading'}
              <progress max={item.file.size} value={item.sent}></progress>
              <span class="muted">Загрузка {Math.round((item.sent / Math.max(1, item.file.size)) * 100)} %</span>
            {:else if item.state === 'working' && item.job}
              <span class="muted" role="status">
                {item.job.state === 'queued' ? 'В очереди' : 'Распознавание'}…
                {#if item.job.pages_total}Страницы: {item.job.pages_done}/{item.job.pages_total}{/if}
              </span>
            {:else if item.state === 'done'}
              <span class="muted">Готово</span>
            {:else if item.state === 'cancelled'}
              <span class="muted">Отменено</span>
            {/if}
            {#if item.error}<p class="error" role="alert">{item.error}</p>{/if}
            <div class="row actions">
              {#if item.state === 'selected'}
                <button type="button" class="primary" onclick={() => start(item)}>
                  {item.recognize ? 'Распознать' : 'Прикрепить'}
                </button>
              {/if}
              {#if item.state === 'working' && item.job}
                <button type="button" onclick={() => cancel(item)}>Отменить распознавание</button>
              {/if}
              {#if item.state === 'failed'}
                <button type="button" onclick={() => retry(item)}>Повторить</button>
              {/if}
              {#if item.job && !item.job.keep_original && ['ready', 'inserted', 'taken'].includes(item.job.state)}
                <button type="button" onclick={() => attachOriginal(item)}>Прикрепить оригинал</button>
              {/if}
              {#if item.state !== 'uploading' && item.state !== 'working'}
                <button type="button" onclick={() => remove(item)}>Убрать</button>
              {/if}
            </div>
          </div>
        {:else}
          <p class="muted">Выберите один или несколько файлов.</p>
        {/each}
      </div>
      <div class="row actions">
        <button type="button" onclick={() => input?.click()}>Добавить файлы</button>
        {#if items.some((i) => i.state === 'selected')}
          <button type="button" class="primary" onclick={startAll}>Начать все</button>
        {/if}
        <Dialog.Close type="button">Закрыть</Dialog.Close>
      </div>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  :global(.dialog.attach-dialog) {
    --dialog-w: 680px;
  }
  .file {
    display: none;
  }
  .attach-items {
    display: grid;
    gap: 8px;
    max-height: 55vh;
    overflow: auto;
    margin-top: 12px;
  }
  .attach-item {
    display: grid;
    gap: 8px;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .attach-head {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    overflow-wrap: anywhere;
  }
  .actions {
    justify-content: flex-end;
    margin-top: 12px;
  }
  progress {
    width: 100%;
  }
</style>
