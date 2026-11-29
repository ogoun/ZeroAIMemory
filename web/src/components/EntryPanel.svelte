<script lang="ts">
  // «Открыть запись» рабочего места «Предложений» (M7.7, спецификация §13.3, решение 189): запись
  // целиком в панели поверх карточки — без ухода со страницы (каркас окна `FormDialog`, широкий; на
  // телефоне — во весь экран): проект, вид, надёжность, статус, ревизия, время записи и правки,
  // показы, полный текст, доказательство, ссылки на файлы и «Связи» (явную связь можно удалить).
  // Основное действие — «Открыть в журнале» (переход в журнал записи).
  import CertaintyBadge from './CertaintyBadge.svelte';
  import FormDialog from './FormDialog.svelte';
  import Links from './Links.svelte';
  import { ApiError, errorText, getEntry, type Certainty, type Entry } from '../lib/api';
  import { STATUS_TEXT } from '../lib/journals';
  import { canWrite } from '../lib/spaceAccess.svelte';
  import { STALE_REASON_TEXT, fileLabel, kindNoun, type FileFact } from '../lib/recordTools';
  import { go } from '../lib/router';
  import { localTime } from '../lib/time';
  import { refRoute } from '../lib/worksApi';

  interface Props {
    user: string;
    /** Запись (`i:<id>`, `t:<id>`); `null` — панель закрыта. */
    target: string | null;
    /** Проект по-человечески (решение, Knowledge). */
    space?: string;
    /** Ссылки на файлы (факты карточки). */
    files?: FileFact[];
    onclose: () => void;
    onexpired: () => void;
  }

  let { user, target, space = '', files = [], onclose, onexpired }: Props = $props();

  let entry = $state<Entry | null>(null);
  let error = $state('');
  let seq = 0;

  $effect(() => {
    const t = target;
    const my = ++seq;
    entry = null;
    error = '';
    if (!t) return;
    getEntry(user, t.replace(/^[a-z]:/, ''))
      .then((e) => {
        if (my === seq) entry = e;
      })
      .catch((e) => {
        if (my !== seq) return;
        if (e instanceof ApiError && e.status === 401) return onexpired();
        error = errorText(e);
      });
  });

  const kindOf = (e: Entry) => kindNoun({ kind: e.kind, insight_kind: typeof e.data.kind === 'string' ? e.data.kind : null });
  const evidenceOf = (e: Entry): Record<string, unknown> | null =>
    e.data.evidence && typeof e.data.evidence === 'object' ? (e.data.evidence as Record<string, unknown>) : null;

  async function openInJournal() {
    const t = target;
    if (!t) return;
    let r;
    try {
      r = await refRoute(user, t);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      throw new Error(errorText(e));
    }
    if (!r) throw new Error('Журнал записи недоступен.');
    onclose();
    go(r);
  }
</script>

<FormDialog
  open={target !== null}
  title={entry?.title ?? 'Запись'}
  subject={[space, entry ? kindOf(entry) : '', target ?? ''].filter(Boolean).join(' · ')}
  submit="Открыть в журнале"
  wide
  {error}
  onsubmit={openInJournal}
  {onclose}
>
  {#if entry}
    {@const e = entry}
    <div class="row meta" data-testid="entry-panel-meta">
      <CertaintyBadge value={(e.certainty ?? null) as Certainty | null} />
      {#if e.status}<span class="chip">{STATUS_TEXT[e.status] ?? e.status}</span>{/if}
      <span class="muted small">ревизия {e.rev} · записано {localTime(e.created_at)} · изменено {localTime(e.updated_at)}</span>
      {#if e.usage}<span class="muted small">показано {e.usage.shown} · открыто {e.usage.opened ?? 0}</span>{/if}
    </div>
    {#if e.retract_reason}<p class="warn small">Отозвано: {e.retract_reason}</p>{/if}
    <pre class="body" data-testid="entry-panel-body">{e.body || '(текста нет)'}</pre>
    {#if evidenceOf(e)}
      {@const ev = evidenceOf(e)!}
      <dl class="evidence">
        <dt>Проверено</dt><dd>{String(ev.checked ?? '')}</dd>
        <dt>Метод</dt><dd>{String(ev.method ?? '')}</dd>
        <dt>Результат</dt><dd>{String(ev.result ?? '')}</dd>
      </dl>
    {/if}
    {#if files.length}
      <h3>Файлы</h3>
      <ul class="files">
        {#each files as f (fileLabel(f))}
          <li>
            <code>{fileLabel(f)}</code>
            {#if f.state === 'stale'}<span class="chip warn-chip">возможно устарело: {STALE_REASON_TEXT[f.stale_reason ?? ''] ?? 'изменился'}{f.stale_at ? `, ${localTime(f.stale_at)}` : ''}</span>{/if}
          </li>
        {/each}
      </ul>
    {/if}
    <h3>Связи</h3>
    <Links {user} kind="entry" id={e.id} writable={canWrite(user, e.space_id)} {onexpired} />
  {:else if !error}
    <p class="muted" aria-busy="true">Загрузка…</p>
  {/if}
</FormDialog>

<style>
  .meta {
    gap: 6px 10px;
    flex-wrap: wrap;
  }
  .body {
    margin: 8px 0;
    padding: 8px 10px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font: 14px/1.5 ui-monospace, Consolas, monospace;
    background: var(--code-bg);
    border-radius: 6px;
  }
  .evidence {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 2px 12px;
    margin: 8px 0;
    font-size: 14px;
  }
  .evidence dt {
    color: var(--muted);
  }
  .evidence dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  h3 {
    margin: 12px 0 4px;
    font-size: 14px;
  }
  .files {
    margin: 0;
    padding-left: 18px;
    overflow-wrap: anywhere;
  }
  .chip {
    display: inline-block;
    margin-left: 4px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    font-size: 12px;
  }
  .warn-chip {
    background: var(--warn-bg);
    color: var(--warn-text);
  }
  .small {
    font-size: 12px;
  }
</style>
