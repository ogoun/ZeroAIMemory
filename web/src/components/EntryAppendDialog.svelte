<script lang="ts">
  // «Дописать» (M7.7, спецификация §13.3, решения 188, 189): окно формы (`FormDialog`, образец
  // M7.3 §6.14) — текст дописки и причина по желанию; запись получает новую ревизию с текстом в
  // конце тела (`PATCH /entries/{id} {append_body}` с `If-Match` ревизии записи), автор — человек
  // сессии. Общее для карточки записи Insights и рабочего места «Предложений». 409 (запись
  // изменилась) — набранное цело, ревизия — свежая, объяснение в окне: отправить снова.
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText, getEntry, isStaleEntry, patchEntry, type Entry } from '../lib/api';
  import { rebaseText } from '../lib/formDraft';
  import { kindNoun } from '../lib/recordTools';

  interface Props {
    user: string;
    /** Запись, к которой дописывают (`null` — окно закрыто). */
    entry: Pick<Entry, 'id' | 'rev' | 'title' | 'kind' | 'data'> | null;
    open: boolean;
    /** Текст при открытии (готовое уточнение исполнителя). */
    initial?: string;
    /** Куда перевести фокус после записи. */
    refocus?: () => Element | null | undefined;
    onclose: () => void;
    /** Дописано: свежая запись и итог строкой. */
    ondone: (e: Entry, notice: string) => void;
    onexpired: () => void;
  }

  let { user, entry, open, initial = '', refocus, onclose, ondone, onexpired }: Props = $props();

  let text = $state('');
  let reason = $state('');
  let rev = $state(0);
  let error = $state('');
  let opened = false;

  $effect(() => {
    if (open && entry && !opened) {
      opened = true;
      text = initial;
      reason = '';
      rev = entry.rev;
      error = '';
    } else if (!open) opened = false;
  });

  const noun = $derived(entry ? kindNoun({ kind: entry.kind, insight_kind: typeof entry.data?.kind === 'string' ? entry.data.kind : null }, 'acc') : 'запись');

  async function submit() {
    const e = entry;
    if (!e) return;
    const t = text.trim();
    if (!t) throw new Error('Текст дописки пуст.');
    error = '';
    let r: Entry;
    try {
      r = await patchEntry(user, e.id, rev, { append_body: t, ...(reason.trim() ? { reason: reason.trim() } : {}) });
    } catch (x) {
      if (x instanceof ApiError && x.status === 401) {
        onexpired();
        return;
      }
      if (isStaleEntry(x)) {
        try {
          rev = (await getEntry(user, e.id)).rev;
        } catch {
          // ревизию не перечитать — объяснение то же, сервер ответит снова
        }
        error = rebaseText([], rev, 'отправьте снова');
        return;
      }
      throw new Error(errorText(x));
    }
    ondone(r, `Дописано в «${e.title}»: новая ревизия ${r.rev}.`);
  }
</script>

<FormDialog
  {open}
  title="Дописать в {noun}"
  subject={entry?.title}
  description="Текст допишется в конец записи новой ревизией от вашего имени; прежние ревизии остаются в истории."
  submit="Дописать"
  wide
  {error}
  {refocus}
  dirty={() => open && text.trim() !== initial.trim()}
  onsubmit={submit}
  {onclose}
>
  <label>
    Текст дописки
    <textarea rows="6" bind:value={text} required data-autofocus></textarea>
  </label>
  <label>
    Причина <span class="muted small">(необязательно)</span>
    <input bind:value={reason} maxlength="500" />
  </label>
</FormDialog>

<style>
  .small {
    font-size: 12px;
  }
</style>
