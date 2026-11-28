<script lang="ts">
  // Работа подробно (M7.7, «Понятные итоги внутренних работ»): раскрытие строки очереди на
  // «Внутренних работах» — принятые элементы (что и куда: проба — «Проверка памяти», кандидат в
  // Rules и уборка — «Предложения»), не записанное при закрытии, отклонённые с причиной, отказы
  // исполнителя с причиной, без итога; у каждой — заголовок записи и её пространство по имени
  // (решение 184), ссылка `i:<id>` — вторичной. У `bad_json` — причины разбора обеих попыток без
  // текста ответа и подсказка рецепта. Нечего раскрыть — ничего. Нативный `<details>`: клавиатура и
  // программа чтения с экрана — без своего кода.
  import { href } from '../lib/router';
  import { hasDetails, workDetails, type DetailLine, type WorkForDetails } from '../lib/worksOutcome';

  let { work, hint = '' }: { work: WorkForDetails; hint?: string } = $props();

  let d = $derived(workDetails(work));

  const LINK: Record<string, { to: string; text: string }> = {
    check: { to: href({ name: 'check' }), text: 'Проверка памяти' },
    proposals: { to: href({ name: 'proposals', proposal: null }), text: 'Предложения' },
  };

  const groups = $derived<{ title: string; lines: DetailLine[]; cls: string }[]>(
    [
      { title: 'Принято', lines: d.accepted, cls: 'ok' },
      { title: 'Отклонено', lines: d.rejected, cls: 'bad' },
      { title: 'Отказ исполнителя', lines: d.skip, cls: '' },
      { title: 'Без итога', lines: d.skipped, cls: '' },
    ].filter((g) => g.lines.length),
  );
</script>

{#if hasDetails(d)}
  <details class="work-details" data-testid="work-details">
    <summary>Подробнее</summary>
    {#if d.json.length || d.schema}
      <p class="small"><b>Ответ модели не разобран</b> (текст ответа не хранится):</p>
      <ul class="small">
        {#each d.json as j, i (i)}<li data-testid="work-json-error">{j}</li>{/each}
        {#if d.schema}<li>ответ — JSON, но не по схеме итога: {d.schema}</li>{/if}
      </ul>
      {#if hint}<p class="small muted" data-testid="work-json-hint">{hint}</p>{/if}
    {/if}
    {#each groups as g (g.title)}
      <p class="small group {g.cls}"><b>{g.title} — {g.lines.length}</b></p>
      <ul class="small lines">
        {#each g.lines as l, i (i)}
          <li data-testid="work-line">
            <span class="rec">{l.title || 'запись'}</span>{#if l.space}<span class="space">{` · ${l.space}`}</span>{/if}
            — {l.text}{#if l.link}{' '}<a href={LINK[l.link].to}>→ {LINK[l.link].text}</a>{/if}
            {#if l.target}<code class="ref">{l.target}</code>{/if}
          </li>
        {/each}
      </ul>
    {/each}
    {#if d.warnings.length}
      <p class="small group"><b>Не записано при закрытии — {d.warnings.length}</b></p>
      <ul class="small lines">
        {#each d.warnings as w, i (i)}<li>{w}</li>{/each}
      </ul>
    {/if}
  </details>
{/if}

<style>
  .work-details {
    margin-top: 4px;
  }
  .work-details summary {
    cursor: pointer;
    font-size: 13px;
    color: var(--accent);
    min-height: 24px;
  }
  .group {
    margin: 6px 0 2px;
  }
  .group.bad {
    color: var(--danger);
  }
  .lines {
    margin: 0;
    padding-left: 18px;
    display: grid;
    gap: 2px;
  }
  .lines li,
  ul li {
    overflow-wrap: anywhere;
  }
  .rec {
    font-weight: 600;
  }
  /* проект — рядом с заголовком записи, обычным начертанием: видно, к чему запись, и не сливается */
  .space {
    font-style: italic;
  }
  .ref {
    margin-left: 6px;
    font-size: 11px;
    opacity: 0.75;
  }
</style>
