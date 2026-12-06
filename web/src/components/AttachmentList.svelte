<script lang="ts">
  // Вложения заметки (M5): имя (ссылка на просмотр), размер, состояние извлечения текста
  // (причина неудачи — по коду, «нужно распознавание»), скачивание и открепление с
  // подтверждением — только при праве записи. «Разобрать снова» (M8.10 §5.3, признак сервера
  // `docs_retry`): у неудачи (кроме «файл больше предела разбора» — повтор не поможет) и у
  // разобранного не полностью по сроку; после — «В очереди на разбор».
  import Prompt, { type Ask } from './Prompt.svelte';
  import { ApiError, blobUrl, detachAttachment, errorText, retryAttachments, type Attachment } from '../lib/api';
  import { errorCode, sizeText, stateText, viewerKind } from '../lib/attachments';
  import { hasFeature } from '../lib/features.svelte';
  import { href } from '../lib/router';

  interface Props {
    user: string;
    space: string;
    node: string;
    items: Attachment[];
    /** Право записи в заметку: открепление. */
    writable: boolean;
    ondetached: (a: Attachment) => void;
    onexpired: () => void;
  }

  let { user, space, node, items, writable, ondetached, onexpired }: Props = $props();

  let ask = $state<Ask | null>(null);
  /** Итог «Разобрать снова» по id вложения (текст вместо кнопки). */
  let retried = $state<Record<string, string>>({});
  /** Id вложения, запрос повтора которого идёт. */
  let retrying = $state<string | null>(null);
  let retryError = $state('');

  /** Пропуск сервера (`skipped.reason`) по-русски. */
  const SKIP_TEXT: Record<string, string> = {
    not_found: 'вложение не найдено',
    too_large: 'файл больше предела разбора — повтор не поможет',
    blob_missing: 'файла всё ещё нет в хранилище',
    done: 'текст уже извлечён полностью',
  };

  const tooLarge = (a: Attachment) => a.extract_state === 'failed' && errorCode(a.extract_error ?? '') === 'too_large';

  /** Повтор разбора имеет смысл: неудача (кроме `too_large`) или частичный по сроку итог. */
  const retryable = (a: Attachment) =>
    (a.extract_state === 'failed' && !tooLarge(a)) || (a.extract_state === 'done' && !!a.extract_partial);

  /** Состояние строкой: частичный по сроку — своя метка; `too_large` — «повтор не поможет». */
  function stateLine(a: Attachment): string {
    if (a.extract_state === 'done' && a.extract_partial) {
      return `разобран не полностью: не уложился в срок${a.ocr_needed ? ' · нужно распознавание' : ''}`;
    }
    const s = stateText(a);
    return tooLarge(a) && hasFeature('docs_retry') ? `${s} — повтор не поможет` : s;
  }

  async function retry(a: Attachment) {
    retrying = a.id;
    retryError = '';
    try {
      const r = await retryAttachments(user, space, [a.id]);
      const skip = r.skipped.find((x) => x.id === a.id);
      retried[a.id] = !skip || skip.reason === 'pending' ? 'В очереди на разбор' : (SKIP_TEXT[skip.reason] ?? skip.reason);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        onexpired();
        return;
      }
      retryError = `Не удалось поставить «${a.filename}» на разбор: ${errorText(e)}`;
    } finally {
      retrying = null;
    }
  }

  const KIND_TEXT: Record<string, string> = {
    pdf: 'PDF',
    docx: 'DOCX',
    sheet: 'таблица',
    slides: 'презентация',
    image: 'картинка',
    text: 'текст',
    none: 'файл',
  };

  function detach(a: Attachment) {
    ask = {
      title: 'Открепить вложение?',
      message: `«${a.filename}» больше не будет вложением этой заметки, его текст пропадёт из поиска. Ссылки на файл в тексте заметки останутся.`,
      confirm: 'Открепить',
      danger: true,
      run: async () => {
        try {
          await detachAttachment(user, node, a.sha256, a.filename);
        } catch (e) {
          if (e instanceof ApiError && e.status === 401) {
            onexpired();
            return;
          }
          throw new Error(errorText(e));
        }
        ondetached(a);
      },
    };
  }
</script>

{#if items.length}
  <ul class="atts" aria-label="Вложения заметки">
    {#each items as a (`${a.sha256}/${a.filename}`)}
      {@const kind = viewerKind(a.filename, a.mime)}
      <li>
        <span class="kind">{KIND_TEXT[kind]}</span>
        <span class="main">
          <a href={href({ name: 'attachment', user, space, node, sha: a.sha256, file: a.filename, locator: null })}
            >{a.filename}</a
          >
          <span class="muted info">
            {sizeText(a.size)} ·
            <span
              class="state"
              class:failed={a.extract_state === 'failed'}
              class:partial={a.extract_state === 'done' && !!a.extract_partial}
              title={a.extract_error ? `Код причины: ${errorCode(a.extract_error)}` : undefined}>{stateLine(a)}</span
            >
          </span>
        </span>
        <a class="dl" href={blobUrl(user, a.sha256, a.filename)} download={a.filename} aria-label={`Скачать ${a.filename}`}>Скачать</a>
        {#if retried[a.id]}
          <span class="muted retried" role="status">{retried[a.id]}</span>
        {:else if writable && retryable(a) && hasFeature('docs_retry')}
          <button
            type="button"
            class="retry"
            aria-label={`Разобрать снова ${a.filename}`}
            disabled={retrying === a.id}
            onclick={() => retry(a)}>Разобрать снова</button
          >
        {/if}
        {#if writable}
          <button type="button" class="danger" aria-label={`Открепить ${a.filename}`} onclick={() => detach(a)}>Открепить</button>
        {/if}
      </li>
    {/each}
  </ul>
  {#if retryError}
    <p class="error" role="alert">{retryError}</p>
  {/if}
{:else}
  <p class="muted">У заметки нет вложений. Файл прикрепляется в редакторе (вставка или перетаскивание).</p>
{/if}

<Prompt bind:ask />

<style>
  .atts {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .atts li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 8px 4px;
    border-bottom: 1px solid var(--border);
  }
  .kind {
    flex: none;
    min-width: 92px;
    font: 11px/18px ui-monospace, Consolas, monospace;
    padding: 0 6px;
    border-radius: 4px;
    background: var(--chip);
    color: var(--muted);
    text-align: center;
  }
  .main {
    flex: 1 1 160px;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .main a {
    overflow-wrap: anywhere;
  }
  .info {
    font-size: 12px;
  }
  .state.failed {
    color: var(--danger);
  }
  .state.partial {
    color: var(--warn-text);
  }
  .retried {
    font-size: 13px;
  }
  .dl {
    font-size: 13px;
  }
  .atts button {
    padding: 3px 10px;
    font-size: 13px;
  }
  /* узкая строка переносится: «Открепить» на своей строке — у правого края, под «Скачать»;
     «Разобрать снова» (или итог повтора) — перед ней, у правого края вместе с ней */
  .atts li > button,
  .atts li > .retried {
    margin-left: auto;
  }
  .atts li > button.retry + button,
  .atts li > .retried + button {
    margin-left: 0;
  }
  /* при касании «Скачать» — цель 44 px, как кнопка «Открепить» (app.css) */
  @media (pointer: coarse) {
    .dl {
      display: inline-flex;
      align-items: center;
      min-height: 44px;
    }
  }
</style>
