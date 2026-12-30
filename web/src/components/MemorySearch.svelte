<script lang="ts">
  import { onDestroy, onMount, tick } from 'svelte';
  import { ApiError, call, messageOf, spaceRef, type SearchItem, type Space } from '../lib/api';
  import { JOURNAL_OF_KIND } from '../lib/journals';
  import { href } from '../lib/router';
  import { snippetParts } from '../lib/snippet';
  import { searchSuggestion } from '../lib/searchSuggestion';
  import { spaceLabel } from '../lib/spaceNames';

  let { user, project, initial='', cache, onclose, onexpired }: {
    user: string;
    initial?:string;
    cache:{history:Map<string,unknown>;withoutHuman:Set<string>};
    project?: Space;
    onclose: () => void;
    onexpired: () => void;
  } = $props();

  type Result = { items: SearchItem[]; answer_html: string | null; model: 'links' | 'answered' | 'unavailable' };
  type Turn = { question: string; result?: Result; error?: string; suggestion?: string | null };
  let turns = $state<Turn[]>([]);
  let query = $state('');
  let field = $state<HTMLTextAreaElement>();
  let log = $state<HTMLDivElement>();
  let pending = $state<AbortController>();
  let modal: HTMLDialogElement;
  type Saved = {turns: Turn[]; top:number; query:string; links:boolean};
  let wide=$state(false), human=$state(true), links=$state(false), checking=$state(false);
  let generation=0, closing=false;
  const scope=()=>JSON.stringify([user,project?spaceRef(project):'',wide,wide||!project?human:false]);
  function remember(){
    if(checking)return;
    const saved:Saved={turns:turns.filter(t=>t.result).slice(-8),top:log?.scrollTop??0,
      query:query||(pending?turns.at(-1)?.question:'')||'',links};
    cache.history.delete(scope());
    cache.history.set(scope(),saved);
    if(cache.history.size>12)cache.history.delete(cache.history.keys().next().value!);
  }
  function body(question:string,only:boolean){
    return {query:question,solution:project&&!wide?spaceRef(project):undefined,
      links_only:only||undefined,exclude_human:(wide||!project)&&!human||undefined};
  }
  async function restore(seed='', keepMode=false){
    const token=++generation;
    const saved=cache.history.get(scope()) as Saved|undefined;
    turns=[]; query=seed||saved?.query||''; if(!keepMode) links=saved?.links??false;
    if(!saved?.turns.length)return;
    checking=true;
    try{
      // Recheck the authorized set of sources before showing a previous model answer.
      const checked:Turn[]=[];
      for(const row of saved.turns){
        const result=await call<Result>('POST','search/dialog',body(row.question,true),user);
        if(token!==generation)return;
        checked.push(JSON.stringify(result.items)===JSON.stringify(row.result?.items)?row:{question:row.question,result});
      }
      turns=checked;
      await tick();
      if(log)log.scrollTop=saved.top;
    } catch(e) {
      if(e instanceof ApiError&&e.status===401)onexpired();
      if(token===generation){cache.history.delete(scope());query ||= saved.turns.at(-1)?.question??''}
    } finally {if(token===generation)checking=false}
  }
  function changeScope(broad:boolean,include:boolean){
    remember();
    wide=broad;
    human=include;
    if(include) cache.withoutHuman.delete(user);
    else cache.withoutHuman.add(user);
    void restore(query,true);
  }
  onMount(() => {
    modal.showModal();
    human=!cache.withoutHuman.has(user);
    void restore(initial);
    field?.focus();
  });
  onDestroy(() => {generation++;if(!closing)remember();pending?.abort()});

  function link(it: SearchItem): string | undefined {
    if (!it.space) return;
    const space = spaceRef(it.space);
    if (it.entry_id) {
      return href({ name: 'journal', user, space, journal: JOURNAL_OF_KIND[it.kind ?? ''] ?? 'insights', entry: it.entry_id });
    }
    const node = it.node_id;
    if (!node) return;
    if (it.kind === 'attachment' && it.blob_sha256 && it.file) {
      return href({ name: 'attachment', user, space, node, sha: it.blob_sha256, file: it.file, locator: it.locator ?? null });
    }
    return href({ name: 'node', user, space, node, anchor: null });
  }

  function cancel() {
    pending?.abort();
    pending = undefined;
    const cancelled = turns.pop();
    if (!query) query = cancelled?.question ?? '';
    field?.focus();
  }

  async function submit() {
    const question = query.trim();
    if (!question || pending || checking) return;
    const controller = new AbortController();
    pending = controller;
    query = '';
    turns.push({ question });
    const turn = turns[turns.length - 1];
    await tick();
    field?.focus();
    if (log) log.scrollTop = log.scrollHeight;
    try {
      const result = await call<Result>('POST', 'search/dialog',
        body(question,links), user, controller.signal);
      if (!controller.signal.aborted) {
        turn.result = result;
        turn.suggestion = searchSuggestion(question, result.items);
      }
    } catch (e) {
      if (controller.signal.aborted) return;
      if (e instanceof ApiError && e.status === 401) onexpired();
      else turn.error = messageOf(e);
    } finally {
      if (pending === controller) pending = undefined;
    }
  }
</script>

<dialog class="panel memory-search" bind:this={modal} onclose={()=>{closing=true;remember();onclose()}} aria-labelledby="memory-title" aria-describedby="memory-scope">
      <header>
        <div>
          <h2 id="memory-title">Поиск по памяти</h2>
          <p id="memory-scope">{project&&!wide?project.name:human?'Все проекты и разделы, включая Human':'Вся память без Human'}</p>
        </div>
        <button type="button" aria-label="Закрыть поиск" onclick={() => modal.close()}>×</button>
      </header>
      <div class="options">
        <select aria-label="Режим поиска" disabled={!!pending||checking} bind:value={links}>
          <option value={false}>Задать вопрос</option><option value={true}>Найти запись</option>
        </select>
        {#if project}
          <select aria-label="Область поиска" disabled={!!pending||checking} value={wide?'all':'project'} onchange={e=>changeScope(e.currentTarget.value==='all',human)}>
            <option value="project">Этот проект</option><option value="all">Вся память</option>
          </select>
        {/if}
        {#if wide||!project}<label><input disabled={!!pending||checking} type="checkbox" checked={human} onchange={e=>changeScope(wide,e.currentTarget.checked)} /> Human</label>{/if}
      </div>
      <div class="history" bind:this={log} role="log" aria-live="polite">
        {#if checking}<p role="status">Проверяем доступ к источникам…</p>{:else if !turns.length}
          <div class="empty">
            <strong>Что найти в памяти?</strong>
            {#if links}<p>Поиск без запроса к модели.</p>{:else}<p>Откройте найденные материалы по ссылкам. Если подключена локальная модель, она также подготовит ответ.</p>{/if}
          </div>
        {/if}
        {#each turns as turn}
          <article>
            <div class="question">{turn.question}</div>
            {#if turn.error}
              <p class="error" role="alert">{turn.error}</p>
            {:else if turn.result}
              {@const result = turn.result}
              {#if turn.suggestion && turn === turns[turns.length - 1] && !query && !pending}
                <button class="suggestion" type="button" onclick={() => {
                  if (query || pending || !turn.suggestion) return;
                  query = turn.suggestion;
                  field?.focus();
                }}>
                  <span>Возможно, вы искали</span> <strong>{turn.suggestion}</strong>
                </button>
              {/if}
              {#if !result.items.length}
                <p class="muted">Совпадений нет. Попробуйте другие слова.</p>
              {:else}
                {#if result.answer_html}
                  <!-- Sanitized on the server by the shared zero-markdown chat renderer. -->
                  <div class="doc answer">{@html result.answer_html}</div>
                {:else if result.model === 'unavailable'}
                  <p class="muted">Локальная модель не ответила. Найденные материалы доступны ниже.</p>
                {/if}
                <h3>Источники <span class="muted">· {result.items.length}</span></h3>
                {#each result.items as it, index}
                  <a class="source" href={link(it)} target="_blank" rel="noopener noreferrer">
                    <span class="title">[{index + 1}] {it.file || it.title || it.path || spaceLabel(it.space)} ↗</span>
                    <small>{[spaceLabel(it.space), it.heading_path, it.locator_text, it.status].filter(Boolean).join(' · ')}</small>
                    {#if it.snippet}
                      <span class="snippet">{#each snippetParts(it.snippet) as part}{#if part.m}<mark>{part.t}</mark>{:else}{part.t}{/if}{/each}</span>
                    {/if}
                  </a>
                {/each}
              {/if}
            {:else}
              <p class="muted" role="status">Ищу материалы…</p>
            {/if}
          </article>
        {/each}
      </div>
      <form onsubmit={(e) => { e.preventDefault(); void submit(); }}>
        <textarea bind:this={field} bind:value={query} rows="2" maxlength="512"
          placeholder="Задайте вопрос…" aria-label="Вопрос"
          onkeydown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
              e.preventDefault();
              void submit();
            }
          }}></textarea>
        {#if pending}
          <button type="button" onclick={cancel}>Отмена</button>
        {:else}
          <button class="primary" type="submit" disabled={checking||!query.trim()}>Искать</button>
        {/if}
      </form>
</dialog>

<style>
  dialog::backdrop { background: rgb(0 0 0 / 0.5); }
  dialog.memory-search[open] {
    color: var(--text);
    width: min(760px, 92vw);
    height: min(800px, 85dvh);
    display: grid;
    grid-template-rows: auto auto minmax(0, 1fr) auto;
    grid-template-columns: minmax(0, 1fr);
    padding: 0;
    overflow: hidden;
  }
  .options {display:flex;gap:8px;align-items:center;flex-wrap:wrap;padding:6px 12px}
  .options select {min-width:0;max-width:100%;flex:1;min-height:40px}
  header, form { display: flex; align-items: center; gap: 12px; padding: 16px 20px; }
  header { justify-content: space-between; border-bottom: 1px solid var(--border); overflow-wrap: anywhere; }
  header button { font-size: 22px; line-height: 1; min-height: 36px; }
  #memory-title { margin: 0; font-size: 18px; }
  #memory-scope { margin: 4px 0 0; color: var(--muted); font-size: 13px; }
  .history { overflow-y: auto; overscroll-behavior: contain; padding: 20px; overflow-wrap: anywhere; }
  .empty { margin: 12vh auto 0; text-align: center; max-width: 410px; line-height: 1.55; }
  .empty strong { font-size: 21px; }
  .suggestion { display: block; max-width: 100%; margin: 12px 0; white-space: normal; overflow-wrap: anywhere; text-align: left; min-height: 44px; }
  .empty p, small { color: var(--muted); }
  article + article { border-top: 1px solid var(--border); margin-top: 20px; padding-top: 20px; }
  .question { width: fit-content; max-width: 88%; margin: 0 0 18px auto; padding: 10px 14px;
    background: var(--selected); border-radius: 14px 14px 2px 14px; white-space: pre-wrap; }
  .answer { max-width: 100%; overflow-x: auto; }
  h3 { font-size: 14px; margin: 16px 0 8px; }
  .source { display: grid; gap: 5px; padding: 12px; border: 1px solid var(--border);
    border-radius: 10px; text-decoration: none; margin-top: 8px; }
  .source:hover, .source:focus-visible { background: var(--hover); border-color: var(--accent); }
  .title { color: var(--accent); font-weight: 600; }
  .snippet { font-size: 14px; color: var(--text); white-space: pre-wrap; }
  form { border-top: 1px solid var(--border); }
  textarea { flex: 1; min-width: 0; max-height: 20dvh; resize: vertical; font: inherit; }
  form button { min-height: 42px; }
  @media (max-width: 719px) {
    dialog.memory-search[open] { width: 100%; max-width: 100%; height: 100dvh; max-height: 100dvh; border-radius: 0; }
    header, form, .history { padding: 12px; }
    form { gap: 8px; padding-bottom: max(12px, env(safe-area-inset-bottom)); }
    textarea { font-size: 16px; }
  }
</style>
