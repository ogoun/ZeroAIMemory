<script lang="ts" module>
  // Чипы статусов ленты с числами (правило счётчиков WebUI, ТЗ §15.1, M8.7): один ряд кнопок-
  // переключателей (`aria-pressed`) в группе с именем — «Идеи», «Вопросы», «Словарь». Число чипа —
  // сколько записей покажет лента, если выбрать его при прочих фильтрах (у «Все» — сумма прочих);
  // нет числа (ещё не пришло, поиск) — чип без него. Полоса (`.strip`, app.css): на телефоне и
  // планшете — одна строка с прокруткой, выбранный чип — в видимой части (`revealSelected`). Имя
  // кнопки — текст «<подпись> <число>» (как было у чипов «Идей»: на нём держатся e2e), атрибут
  // `data-chip` — id чипа.
  /** Чип: id, подпись и число записей (нет — без числа). */
  export interface StatusChip {
    id: string;
    title: string;
    count?: number;
  }
</script>

<script lang="ts">
  import { revealSelected } from '../lib/viewport.svelte';

  interface Props {
    /** Имя группы для чтения с экрана («Статус идей»). */
    label: string;
    chips: StatusChip[];
    selected: string;
    onselect: (id: string) => void;
  }

  let { label, chips, selected, onselect }: Props = $props();
</script>

<div class="strip status-chips" role="group" aria-label={label} use:revealSelected={selected}>
  {#each chips as c (c.id)}
    <button type="button" class="schip" aria-pressed={selected === c.id} data-chip={c.id} onclick={() => onselect(c.id)}>
      {c.title}{#if c.count !== undefined}{' '}<span class="count">{c.count}</span>{/if}
    </button>
  {/each}
</div>

<style>
  .status-chips {
    min-width: 0;
    max-width: 100%;
    gap: 6px;
  }
  /* при касании — зазор между чипами полосы (`--touch-gap`, app.css) */
  @media (pointer: coarse) {
    .status-chips {
      gap: var(--touch-gap);
    }
  }
  .schip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .schip[aria-pressed='true'] {
    border-color: var(--accent);
    color: var(--accent);
    background: var(--selected);
  }
  .count {
    margin-left: 2px;
    color: var(--muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }
  [aria-pressed='true'] .count {
    color: inherit;
  }
</style>
