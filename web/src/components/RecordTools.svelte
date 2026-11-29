<script lang="ts">
  // Действия с записью на рабочем месте «Предложений» (M7.7, спецификация §13.3, решения 188, 189):
  // «Открыть запись» (панель `EntryPanel`), «Дописать», «Связать с…», «Сменить надёжность» или
  // «Подтвердить гипотезу» (у гипотезы, если среди связанных есть более поздняя `theorem`/`axiom`),
  // «Триггеры» (у insight) — окна общих компонентов карточки Insights. Перед окном запись
  // перечитывается (ревизия — текущая). После действия — `ondone` с итогом строкой: карточка
  // предложения остаётся открытой и перечитывает факты. Без права записи в пространстве записи
  // (`writable` — `canWrite`, M7.7 §13.6) — только «Открыть запись».
  import EntryAppendDialog from './EntryAppendDialog.svelte';
  import EntryCertaintyDialog from './EntryCertaintyDialog.svelte';
  import EntryLinkDialog from './EntryLinkDialog.svelte';
  import EntryPanel from './EntryPanel.svelte';
  import EntryTriggersDialog from './EntryTriggersDialog.svelte';
  import { ApiError, errorText, getEntry, type Entry } from '../lib/api';
  import type { FileFact, LinkSuggestion, Proof } from '../lib/recordTools';

  interface Props {
    user: string;
    /** Запись: ссылка, заголовок, вид журнала и insight, надёжность, статус. */
    record: { ref: string; title: string; kind?: string | null; insight_kind?: string | null; certainty?: string | null; status?: string | null };
    /** Проект записи по-человечески. */
    space?: string;
    files?: FileFact[];
    suggestions?: LinkSuggestion[];
    proofs?: Proof[];
    /** Право записи в пространстве записи (`canWrite`). */
    writable?: boolean;
    ondone: (notice: string) => void;
    onexpired: () => void;
  }

  let { user, record, space = '', files = [], suggestions = [], proofs = [], writable = false, ondone, onexpired }: Props = $props();

  type Mode = 'none' | 'panel' | 'append' | 'link' | 'certainty' | 'confirm' | 'triggers';
  let mode = $state<Mode>('none');
  let entry = $state<Entry | null>(null);
  let error = $state('');

  const insight = $derived(record.kind === 'insight');
  const live = $derived(!record.status || record.status === 'active' || record.status === 'revisit');
  const canConfirm = $derived(insight && record.certainty === 'hypothesis' && proofs.length > 0);

  /** Открыть окно `m`: запись — свежая (ревизия для `If-Match`). */
  async function openMode(m: Exclude<Mode, 'none' | 'panel'>) {
    error = '';
    try {
      entry = await getEntry(user, record.ref.replace(/^[a-z]:/, ''));
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      error = `Запись ${record.ref}: ${errorText(e)}`;
      return;
    }
    mode = m;
  }

  function done(msg: string) {
    mode = 'none';
    ondone(msg);
  }

  const toolbar = () => document.querySelector<HTMLElement>(`[data-record-tools="${CSS.escape(record.ref)}"] button`);
</script>

<div class="row tools" role="group" aria-label="Действия с записью «{record.title}»" data-record-tools={record.ref}>
  <button type="button" onclick={() => (mode = 'panel')}>Открыть запись</button>
  {#if live && writable}
    <button type="button" onclick={() => openMode('append')}>Дописать</button>
    <button type="button" onclick={() => openMode('link')}>Связать с…</button>
    {#if canConfirm}
      <button type="button" onclick={() => openMode('confirm')}>Подтвердить гипотезу</button>
    {/if}
    {#if insight}
      <button type="button" onclick={() => openMode('certainty')}>Сменить надёжность</button>
      <button type="button" onclick={() => openMode('triggers')}>Триггеры</button>
    {/if}
  {/if}
</div>
{#if error}<p class="error small" role="alert">{error}</p>{/if}

<EntryPanel {user} target={mode === 'panel' ? record.ref : null} {space} {files} onclose={() => (mode = 'none')} {onexpired} />
<EntryAppendDialog {user} {entry} open={mode === 'append' && entry !== null} refocus={toolbar} onclose={() => (mode = 'none')} ondone={(_, m) => done(m)} {onexpired} />
<EntryLinkDialog
  {user}
  source={{ ref: record.ref, title: record.title }}
  open={mode === 'link'}
  {suggestions}
  refocus={toolbar}
  onclose={() => (mode = 'none')}
  ondone={done}
  {onexpired}
/>
<EntryCertaintyDialog
  {user}
  {entry}
  open={(mode === 'certainty' || mode === 'confirm') && entry !== null}
  confirm={mode === 'confirm'}
  {proofs}
  refocus={toolbar}
  onclose={() => (mode = 'none')}
  ondone={(_, m) => done(m)}
  onfresh={(e) => (entry = e)}
  {onexpired}
/>
<EntryTriggersDialog
  {user}
  {entry}
  open={mode === 'triggers' && entry !== null}
  titled
  refocus={toolbar}
  onclose={() => (mode = 'none')}
  ondone={(_, m) => done(m)}
  onfresh={(e) => (entry = e)}
  {onexpired}
/>

<style>
  .tools {
    flex-wrap: wrap;
    gap: 6px;
    margin: 6px 0 0;
  }
  .tools button {
    padding: 2px 10px;
  }
  .small {
    font-size: 13px;
  }
</style>
