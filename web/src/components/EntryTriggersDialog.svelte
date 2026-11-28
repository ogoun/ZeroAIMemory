<script lang="ts">
  // «Триггеры» insight (M7.3 §6.14, с M7.7 — общий компонент карточки записи Insights и рабочего
  // места «Предложений», спецификация §13.3): окно формы — набор триггеров подсказки (тип, шаблон,
  // инструменты), «Добавить» и «×» правят черновик, «Сохранить триггеры» заменяет набор целиком
  // (`PATCH /entries/{id} {triggers}` с ревизией записи). 409 — запись перечитана, черновик цел,
  // расхождения помечены (`rebase`), окно открыто.
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText, getEntry, isStaleEntry, patchEntry, type Entry, type NewTrigger, type TriggerType } from '../lib/api';
  import { isDirty, rebase, rebaseText } from '../lib/formDraft';
  import { TRIGGER_TEXT, TRIGGER_TYPES } from '../lib/journals';
  import { kindNoun } from '../lib/recordTools';

  interface Props {
    user: string;
    entry: Entry | null;
    open: boolean;
    /** Заголовок окна с видом записи («Заменить триггеры ловушки») — у «Предложений». */
    titled?: boolean;
    refocus?: () => Element | null | undefined;
    onclose: () => void;
    ondone: (e: Entry, notice: string) => void;
    onfresh?: (e: Entry) => void;
    onexpired: () => void;
  }

  let { user, entry, open, titled = false, refocus, onclose, ondone, onfresh, onexpired }: Props = $props();

  let tDraft = $state<NewTrigger[]>([]);
  let tType = $state<TriggerType>('keyword');
  let tPattern = $state('');
  let tTools = $state('');
  let rev = $state(0);
  let error = $state('');
  let clash = $state<string[]>([]);
  let base: Record<string, unknown> = {};
  let opened = false;

  const LABEL: Record<string, string> = { triggers: 'триггеры', pattern: 'шаблон', tools: 'инструменты' };

  const fieldsOf = (e: Entry): Record<string, unknown> => ({
    triggers: (e.triggers ?? []).map((t) => ({ type: t.type, pattern: t.pattern, tools: t.tools })),
    pattern: '',
    tools: '',
  });
  const fieldsNow = () => ({ triggers: tDraft.map((t) => ({ ...t })), pattern: tPattern, tools: tTools });
  function setFields(f: Record<string, unknown>) {
    tDraft = (f.triggers as NewTrigger[]).map((t) => ({ ...t }));
    tPattern = typeof f.pattern === 'string' ? f.pattern : '';
    tTools = typeof f.tools === 'string' ? f.tools : '';
  }

  $effect(() => {
    if (open && entry && !opened) {
      opened = true;
      base = fieldsOf(entry);
      setFields(base);
      tType = 'keyword';
      rev = entry.rev;
      error = '';
      clash = [];
    } else if (!open) opened = false;
  });

  const clashed = (k: string) => clash.includes(k) || undefined;

  /** «Добавить» триггер в черновик окна (кнопка и Enter в поле шаблона — не отправка окна). */
  function addTrigger() {
    const pattern = tPattern.trim();
    if (!pattern) return;
    const tools = tTools
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    tDraft = [...tDraft, { type: tType, pattern, tools: tools.length ? tools : null }];
    tPattern = '';
    tTools = '';
  }

  async function submit() {
    const e = entry;
    if (!e) return;
    error = '';
    let r: Entry;
    try {
      r = await patchEntry(user, e.id, rev, { triggers: tDraft });
    } catch (x) {
      if (x instanceof ApiError && x.status === 401) {
        onexpired();
        return;
      }
      if (isStaleEntry(x)) {
        let fresh: Entry;
        try {
          fresh = await getEntry(user, e.id);
        } catch (y) {
          error = errorText(y);
          return;
        }
        const next = fieldsOf(fresh);
        const rb = rebase(fieldsNow(), base, next);
        setFields(rb.fields);
        base = next;
        rev = fresh.rev;
        clash = rb.clash.map(String);
        onfresh?.(fresh);
        error = rebaseText(clash.map((k) => LABEL[k] ?? k), fresh.rev);
        return;
      }
      throw new Error(errorText(x));
    }
    ondone(r, 'Триггеры сохранены.');
  }

  const title = $derived(
    titled && entry ? `Заменить триггеры ${kindNoun({ kind: entry.kind, insight_kind: typeof entry.data?.kind === 'string' ? entry.data.kind : null }, 'gen')}` : 'Триггеры',
  );
</script>

<FormDialog
  {open}
  {title}
  subject={entry?.title}
  description={titled ? 'Набор триггеров подсказки заменится целиком.' : undefined}
  submit="Сохранить триггеры"
  wide
  {error}
  {refocus}
  dirty={() => open && entry !== null && isDirty(fieldsNow(), base)}
  onsubmit={submit}
  {onclose}
>
  {#if tDraft.length === 0}<p class="muted">Триггеров нет.</p>{/if}
  {#if clashed('triggers')}<p class="clash-note">триггеры изменены и здесь, и в другом месте</p>{/if}
  {#if tDraft.length}
    <ul class="triggers" class:clash={clashed('triggers')}>
      {#each tDraft as t, i (i)}
        <li>
          <span class="chip">{TRIGGER_TEXT[t.type]}</span> <code>{t.pattern}</code>
          {#if t.tools?.length}<span class="muted small">({t.tools.join(', ')})</span>{/if}
          <button type="button" class="danger small-btn" aria-label="Удалить триггер {t.pattern}" onclick={() => (tDraft = tDraft.filter((_, j) => j !== i))}
            >×</button
          >
        </li>
      {/each}
    </ul>
  {/if}
  <div class="row add-trigger" role="group" aria-label="Новый триггер">
    <select bind:value={tType} aria-label="Тип триггера">
      {#each TRIGGER_TYPES as x (x)}<option value={x}>{TRIGGER_TEXT[x]}</option>{/each}
    </select>
    <input
      bind:value={tPattern}
      placeholder="шаблон"
      aria-label="Шаблон триггера"
      data-autofocus
      onkeydown={(e) => {
        // Enter в шаблоне — добавить триггер в черновик, а не сохранить окно
        if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey) {
          e.preventDefault();
          addTrigger();
        }
      }}
    />
    <input bind:value={tTools} placeholder="инструменты: Write, Bash" aria-label="Инструменты" />
    <button type="button" onclick={addTrigger}>Добавить</button>
  </div>
</FormDialog>

<style>
  .add-trigger input {
    flex: 1 1 160px;
    width: auto !important;
    min-width: 0;
  }
  .triggers {
    margin: 0;
    padding-left: 18px;
  }
  .chip {
    display: inline-block;
    margin-left: 4px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--chip);
    font-size: 12px;
  }
  .small {
    font-size: 12px;
  }
  /* «×» триггера — прежний кегль: общее `button.small-btn` (app.css) задаёт 12 px */
  .small-btn {
    padding: 0 6px;
    font-size: inherit;
  }
</style>
