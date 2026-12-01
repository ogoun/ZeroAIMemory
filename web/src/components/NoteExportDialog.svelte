<script lang="ts" module>
  import type { ExportFormat } from '../lib/noteExport';

  /** Последний выбранный формат — до перезагрузки страницы. */
  let last: ExportFormat = 'md';
</script>

<script lang="ts">
  // Экспорт заметки (M8.6, спецификация §1, §4; ленивый чанк — открывают пункт «Экспорт…» меню
  // заметки в дереве и кнопка «Экспорт…» открытой заметки): формат «Markdown (.md)» или «PDF»,
  // «Скачать» — `GET /notes/{id}/export?format=…` клиентом API (cookie сессии, `X-Zam-User`
  // администратора), файл — из Blob с именем из `Content-Disposition` (`noteExport.ts`). Пока файл
  // строится (PDF — на сервере), окно занято и не закрывается; отказ — текстом в окне; файл
  // сохранён — окно закрывается. Каркас — общий `FormDialog`.
  import FormDialog from './FormDialog.svelte';
  import { ApiError, request } from '../lib/api';
  import { FORMATS, exportFailText, exportPath, fallbackName, fileNameOf } from '../lib/noteExport';

  interface Props {
    /** id пользователя заметки (`X-Zam-User` администратора). */
    user: string;
    /** id заметки. */
    node: string;
    /** Путь заметки в пространстве (подпись окна и имя файла, если сервер его не дал). */
    path: string;
    onclose: () => void;
    onexpired: () => void;
  }

  let { user, node, path, onclose, onexpired }: Props = $props();

  let format = $state<ExportFormat>(last);
  let busy = $state(false);
  let error = $state('');

  /** Сохранить Blob файлом: ссылка с `download`, адрес Blob освобождается после начала загрузки. */
  function save(blob: Blob, name: string) {
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = name;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  }

  async function run() {
    last = format;
    busy = true;
    error = '';
    try {
      const r = await request('GET', exportPath(node, format), { user });
      const blob = await r.blob();
      save(blob, fileNameOf(r.headers.get('Content-Disposition'), fallbackName(path, format)));
      onclose();
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      // текст отказа — `detail` problem+json сервера (не `statusText` по-английски)
      const detail = e instanceof ApiError && typeof e.problem?.detail === 'string' ? e.problem.detail : '';
      error = `Не удалось скачать: ${exportFailText(e instanceof ApiError ? e.status : 0, detail)}.`;
    } finally {
      busy = false;
    }
  }
</script>

<FormDialog open title="Экспорт заметки" subject={path} submit="Скачать" {busy} {error} onsubmit={run} {onclose}>
  <fieldset class="formats" disabled={busy}>
    <legend>Формат файла</legend>
    {#each FORMATS as f, n (f.value)}
      <label class="opt inline">
        <input type="radio" name="export-format" value={f.value} bind:group={format} data-autofocus={n === 0 ? '' : undefined} />
        <span class="text">
          <b>{f.label}</b>
          <span class="muted small">{f.hint}</span>
        </span>
      </label>
    {/each}
  </fieldset>
  <p class="muted small" role="status">{busy ? (format === 'pdf' ? 'Строится PDF…' : 'Готовится файл…') : ''}</p>
</FormDialog>

<style>
  .formats {
    display: grid;
    gap: 6px;
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  legend {
    padding: 0;
    margin-bottom: 4px;
  }
  .opt {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    cursor: pointer;
  }
  .opt:hover {
    background: var(--hover);
  }
  .opt:has(input:checked) {
    border-color: var(--accent);
    background: var(--selected);
  }
  .opt input {
    margin: 4px 0 0;
    flex: none;
  }
  .text {
    display: grid;
    gap: 2px;
  }
  .small {
    font-size: 13px;
  }
  /* сенсорный ввод (§5.1 п. 2): вариант — не ниже 44 px */
  @media (pointer: coarse) {
    .opt {
      min-height: 44px;
    }
  }
</style>
