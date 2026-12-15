<script lang="ts">
  import { ApiError, errorText, type SessionSnapshot, type SubagentData } from '../lib/api';
  import { go } from '../lib/router';

  let { d, data, who, onexpired, refRoute }: {
    refRoute: typeof import('../lib/worksApi').refRoute;
    d: SubagentData;
    data: SessionSnapshot['data'] | null;
    who: string;
    onexpired: () => void;
  } = $props();
  let failed = $derived(data?.commands.filter(c => c.failed) ?? []);
  let refError = $state('');
  /** Запись итога субагента (`i:…`, `c:…`, `n:…`) — в её журнал или заметку. */
  async function openRef(ref: string) {
    refError = '';
    try {
      const owner = who;
      const r = await refRoute(owner, ref);
      if (owner !== who) return;
      if (r) go(r);
      else refError = `Запись ${ref} недоступна: удалена или вне ваших пространств.`;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return onexpired();
      refError = `Запись ${ref}: ${errorText(e)}`;
    }
  }
</script>

{#if d.title}
  <h5>Задача</h5>
  <p class="sub-title" data-part="title">{d.title}</p>
  {#if d.task}<pre class="text" data-part="task">{d.task}</pre>{/if}
{:else if d.task}
  <h5>Задача</h5>
  <pre class="text" data-part="task">{d.task}</pre>
{/if}
{#if d.result}
  <h5>Итог</h5>
  <pre class="text" data-part="result">{d.result}</pre>
{:else}
  <p class="muted small" data-part="result">итога нет</p>
{/if}
{#if data?.files.length}
  <h5>Изменённые файлы ({data.files.length})</h5>
  <ul data-part="files">{#each data.files as f, i (i)}<li><code>{f}</code></li>{/each}</ul>
{/if}
{#if d.files_read.length}
  <h5>Прочитанные файлы ({d.files_read.length})</h5>
  <ul data-part="read">{#each d.files_read as f, i (i)}<li><code>{f}</code></li>{/each}</ul>
{/if}
{#if failed.length}
  <h5>Неудачные команды ({failed.length})</h5>
  <ul data-part="failed">{#each failed as c, i (i)}<li><code>{c.cmd}</code></li>{/each}</ul>
{/if}
{#if d.entries.length}
  <h5>Записи памяти ({d.entries.length})</h5>
  {#if refError}<p class="error" role="alert">{refError}</p>{/if}
  <div class="refs" data-part="entries">
    {#each d.entries as e (e)}
      <button type="button" class="link ref" aria-label="Открыть запись {e}" onclick={() => openRef(e)}>{e}</button>
    {/each}
  </div>
{/if}
{#if d.facts.length}
  <h5>Факты ({d.facts.length})</h5>
  <ul data-part="facts">{#each d.facts as f, i (i)}<li><code>{f}</code></li>{/each}</ul>
{/if}

<style>
  .small { font-size: 12px; }
  pre.text {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: inherit;
    font-size: 13px;
  }
  .sub-title {
    margin: 0 0 4px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  h5 {
    margin: 6px 0 2px;
    font-size: 12px;
  }
  ul {
    margin: 0;
    padding-left: 18px;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .refs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  @media (pointer: coarse) {
    .ref { min-height: 44px; }
  }
</style>
