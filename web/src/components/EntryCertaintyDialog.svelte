<script lang="ts">
  // «Статус надёжности» и «Подтвердить гипотезу» (M7.3 §6.14, с M7.7 — общий компонент карточки
  // записи Insights и рабочего места «Предложений», спецификация §13.3, решения 188, 189): окно
  // формы — статус (`axiom`, `theorem`, `hypothesis`, без статуса; человеку доступны все),
  // доказательство `theorem` (что проверено, как, результат — необязательно) и причина по желанию.
  // `confirm` — «Подтвердить гипотезу»: статус `theorem` сразу, доказательство-ссылка — одна из
  // более поздних записей `theorem`/`axiom` (`proofs`), выбор заполняет поля доказательства.
  // 409 (запись изменилась) — запись перечитана, нетронутое поле — из свежей записи, набранное
  // остаётся, расхождения помечены (`rebase`, `formDraft.ts`), окно открыто.
  import FormDialog from './FormDialog.svelte';
  import { ApiError, errorText, getEntry, isStaleEntry, patchEntry, type Certainty, type Entry } from '../lib/api';
  import { isDirty, rebase, rebaseText } from '../lib/formDraft';
  import { CERTAINTIES, CERTAINTY_TEXT } from '../lib/journals';
  import type { Proof } from '../lib/recordTools';

  interface Props {
    user: string;
    entry: Entry | null;
    open: boolean;
    /** «Подтвердить гипотезу» (иначе — «Статус надёжности»). */
    confirm?: boolean;
    proofs?: Proof[];
    refocus?: () => Element | null | undefined;
    onclose: () => void;
    ondone: (e: Entry, notice: string) => void;
    /** Запись перечитана после 409 (карточка под окном — свежая ревизия). */
    onfresh?: (e: Entry) => void;
    onexpired: () => void;
  }

  let { user, entry, open, confirm = false, proofs = [], refocus, onclose, ondone, onfresh, onexpired }: Props = $props();

  let cTo = $state<'' | Certainty>('');
  let cReason = $state('');
  let evChecked = $state('');
  let evMethod = $state('');
  let evResult = $state('');
  let proof = $state('');
  let rev = $state(0);
  let error = $state('');
  let clash = $state<string[]>([]);
  let base: Record<string, unknown> = {};
  let opened = false;

  const LABEL: Record<string, string> = { to: 'статус надёжности', reason: 'причина', checked: 'проверено', method: 'метод', result: 'результат' };

  function fieldsOf(e: Entry): Record<string, unknown> {
    const ev = e.data.evidence && typeof e.data.evidence === 'object' ? (e.data.evidence as Record<string, unknown>) : null;
    const s = (k: string) => (typeof ev?.[k] === 'string' ? (ev[k] as string) : '');
    return { to: confirm ? 'theorem' : (e.certainty ?? ''), reason: '', checked: s('checked'), method: s('method'), result: s('result') };
  }
  const fieldsNow = () => ({ to: cTo, reason: cReason, checked: evChecked, method: evMethod, result: evResult });
  function setFields(f: Record<string, unknown>) {
    const s = (k: string) => (typeof f[k] === 'string' ? (f[k] as string) : '');
    cTo = s('to') as Certainty | '';
    cReason = s('reason');
    evChecked = s('checked');
    evMethod = s('method');
    evResult = s('result');
  }

  $effect(() => {
    if (open && entry && !opened) {
      opened = true;
      base = fieldsOf(entry);
      setFields(base);
      rev = entry.rev;
      error = '';
      clash = [];
      proof = '';
      // одно доказательство — выбрано сразу
      if (confirm && proofs.length === 1) choose(proofs[0].ref);
    } else if (!open) opened = false;
  });

  /** Выбор доказательства-ссылки: поля доказательства — из неё (результат пишет человек). */
  function choose(ref: string) {
    proof = ref;
    const p = proofs.find((x) => x.ref === ref);
    if (!p || !entry) return;
    evChecked = `гипотеза «${entry.title}» против более поздней записи ${p.ref} «${p.title}»`;
    evMethod = `сверка с записью ${p.ref} (${p.certainty ?? 'theorem'}, ${p.space})`;
    if (!evResult.trim()) evResult = 'подтверждено более поздней записью';
  }

  const clashed = (k: string) => clash.includes(k) || undefined;

  async function submit() {
    const e = entry;
    if (!e) return;
    if (confirm && proofs.length && !proof) throw new Error('Выберите запись-доказательство.');
    error = '';
    const reason = cReason.trim();
    const to = cTo === '' ? null : cTo;
    // человеку доказательство для theorem необязательно (§7.5, R8): заполнено — в data.evidence
    let data: Record<string, unknown> | undefined;
    if (to === 'theorem') {
      const ev = { checked: evChecked.trim(), method: evMethod.trim(), result: evResult.trim() };
      if (ev.checked || ev.method || ev.result) data = { ...e.data, evidence: ev };
    }
    let r: Entry;
    try {
      r = await patchEntry(user, e.id, rev, { certainty: to, ...(reason ? { reason } : {}), ...(data ? { data } : {}) });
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
    ondone(r, confirm ? `Гипотеза подтверждена: «${e.title}» — theorem.` : 'Статус надёжности изменён.');
  }
</script>

<FormDialog
  {open}
  title={confirm ? 'Подтвердить гипотезу' : 'Статус надёжности'}
  subject={entry?.title}
  description={confirm
    ? 'Гипотеза станет theorem; доказательство — ссылка на более позднюю запись, которая её подтверждает.'
    : 'Вы действуете как человек: доступны все статусы, в том числе axiom; причина необязательна.'}
  submit={confirm ? 'Подтвердить гипотезу' : 'Сохранить'}
  {error}
  {refocus}
  dirty={() => open && entry !== null && (isDirty(fieldsNow(), base) || proof !== '')}
  onsubmit={submit}
  {onclose}
>
  {#if confirm && proofs.length}
    <fieldset class="proofs">
      <legend>Доказательство</legend>
      {#each proofs as p (p.ref)}
        <label class="opt"
          ><input type="radio" name="proof" checked={proof === p.ref} onchange={() => choose(p.ref)} data-autofocus={proofs.length > 1 && proofs[0].ref === p.ref ? '' : undefined} />
          <span>{p.title} <span class="muted small">{p.space} · {p.certainty ?? ''} · {p.ref}</span></span></label
        >
      {/each}
    </fieldset>
  {/if}
  {#if !confirm}
    <!-- главный выбор окна — статус: фокус при открытии — на выбранном -->
    <fieldset class="row opts" class:clash={clashed('to')}>
      <legend class="sr">Новый статус{clashed('to') ? ' — изменено и здесь, и в другом месте' : ''}</legend>
      {#each CERTAINTIES as x (x)}
        <label class="inline opt" title={CERTAINTY_TEXT[x]}
          ><input type="radio" bind:group={cTo} value={x} data-autofocus={cTo === x ? '' : undefined} /> {x}</label
        >
      {/each}
      <label class="inline opt"><input type="radio" bind:group={cTo} value="" data-autofocus={cTo === '' ? '' : undefined} /> без статуса</label>
    </fieldset>
    {#if clashed('to')}<p class="clash-note" aria-hidden="true">статус изменён и здесь, и в другом месте</p>{/if}
  {/if}
  {#if cTo === 'theorem'}
    <div class="ev">
      <p class="muted small">Доказательство (data.evidence) <span class="muted small">(необязательно)</span>: что проверено, как и с каким результатом.</p>
      <label class:clash={clashed('checked')}>Проверено {@render note('checked')}<input bind:value={evChecked} data-autofocus={confirm && proofs.length <= 1 ? '' : undefined} /></label>
      <label class:clash={clashed('method')}>Метод {@render note('method')}<input bind:value={evMethod} /></label>
      <label class:clash={clashed('result')}>Результат {@render note('result')}<input bind:value={evResult} /></label>
    </div>
  {/if}
  <label>Причина <span class="muted small">(необязательно)</span> <textarea bind:value={cReason} rows="2"></textarea></label>
</FormDialog>

{#snippet note(k: string)}
  {#if clashed(k)}<span class="clash-note">изменено и здесь, и в другом месте</span>{/if}
{/snippet}

<style>
  .opt {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  .proofs .opt {
    display: flex;
    align-items: baseline;
    overflow-wrap: anywhere;
  }
  fieldset {
    border: 0;
    padding: 0;
    margin: 0;
    min-width: 0;
  }
  .proofs {
    display: grid;
    gap: 6px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .ev {
    display: grid;
    gap: 6px;
    padding: 8px;
    border-left: 3px solid var(--callout-tip);
  }
  .small {
    font-size: 12px;
  }
</style>
