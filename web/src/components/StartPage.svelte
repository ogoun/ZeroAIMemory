<script lang="ts">
  import { ApiError, listSpaces, listEntries, spaceRef, type Entry, type Space } from '../lib/api';
  import { href } from '../lib/router';
  import { localTime } from '../lib/time';
  import { listSessions } from '../lib/sessionApi';
  import { topSessions } from '../lib/workJournal';
  import TaskAttention from './TaskAttention.svelte';
  let {user,selected,disabled,onexpired,oncreate,onsearch}:{
    user:string;selected:string;disabled:boolean;onexpired:()=>void;
    oncreate:(s:Space)=>void;onsearch:(s?:Space,journal?:boolean)=>void;
  }=$props();
  let options=$state<Space[]>([]), chosen=$state(''), failed=$state(false);
  let current=$derived(options.find(s=>spaceRef(s)===chosen));
  let project=$derived(current?.kind==='solution'?current:undefined);
  let tasks=$state<Entry[]>([]), decisions=$state<Entry[]>([]), last=$state('');
  let busy=$state(false), refresh=$state(0);
  function error(e:unknown){
    if(e instanceof ApiError&&e.status===401)onexpired();
    else failed=true;
  }
  $effect(()=>{
    const owner=user, ref=selected;
    refresh;
    let valid=true;
    failed=false;
    listSpaces(owner).then(r=>{
      if(!valid)return;
      options=r.spaces.filter(s=>s.kind==='knowledge'||s.kind==='solution');
      const s=options.find(s=>spaceRef(s)===ref)||options.find(s=>spaceRef(s)===chosen)||options.find(s=>s.kind==='knowledge')||options[0];
      chosen=s?spaceRef(s):'';
    },e=>{if(valid){options=[];error(e)}});
    return ()=>{valid=false};
  });
  $effect(()=>{
    const s=current, owner=user;
    let active=true;
    tasks=[];decisions=[];last='';
    if(!s)return;
    const space=spaceRef(s);
    busy=true;failed=false;
    const failure=(e:unknown)=>{if(active)error(e)};
    Promise.all([
      listEntries(owner,space,{kind:'task',status:['in_progress','blocked','open'],limit:8}).then(r=>{if(active)tasks=r.items},failure),
      listEntries(owner,space,{kind:'insight',dataKind:'decision',status:['active'],limit:4}).then(r=>{if(active)decisions=r.items},failure),
      s.kind==='solution'&&listSessions({solution:space,light:true,limit:40},owner).then(r=>{
        if(active)last=topSessions(r.items,space)[0]?.last_seen_at??'';
      },failure)
    ]).finally(()=>{if(active)busy=false});
    return ()=>{active=false};
  });
</script>
<div class="start">
  <div class="actions">
    <select aria-label="Открыть проект" bind:value={chosen}>
      {#each options as s}<option value={spaceRef(s)}>{s.name}</option>{/each}
    </select>
    <button class="primary" disabled={disabled||!current||current.access==='ro'} onclick={()=>current&&oncreate(current)}>Создать заметку</button>
    <a href={href({name:'mysolutions'})}>Открыть проект</a>
    <a href={href({name:'agentsetup'})}>Подключить агента</a>
  </div>
  {#if failed}<p role="alert">Не удалось открыть обзор проекта. <button onclick={()=>refresh++}>Повторить</button></p>{/if}
  {#if current}
    <p class="muted">Доступ агента зависит от прав токена и выбранного проекта. Для раздела Human нужно отдельное разрешение.</p>
    <div class="actions">
      <button {disabled} onclick={()=>onsearch(project)}>{project?'Поиск в проекте':'Поиск по всей памяти'}</button>
      {#if project}<button {disabled} onclick={()=>onsearch(project,true)}>В работе {last?' · '+localTime(last):''}</button>{/if}
    </div>
    <div class="cards" aria-busy={busy}>
      {#each [tasks,decisions] as rows,i}
        {@const journal=i?'insights':'tasks'}
        <section>
          <h2><a href={href({name:'journal',user,space:chosen,journal,entry:null})}>{i?'Последние решения':'Открытые задачи'} ↗</a></h2>
          {#each rows as row (row.id)}
            <article>
              <a href={href({name:'journal',user,space:chosen,journal,entry:row.id})}>{row.title}</a>
              <small class="muted">{row.status==='blocked'?'Заблокировано · ':row.status==='in_progress'?'В работе · ':''}{localTime(row.updated_at)}</small>
              {#if !i}<TaskAttention {user} entry={row} {onexpired}/>{/if}
            </article>
          {:else}<p class="muted">{busy?'Загрузка…':failed?'История недоступна':'Здесь пока нет записей.'}</p>{/each}
        </section>
      {/each}
    </div>
  {/if}
</div>
<style>
  .start{text-align:left;overflow-wrap:anywhere;line-height:1.45}
  .actions{display:flex;flex-wrap:wrap;align-items:center;gap:10px 16px}
  .actions select{flex:1 1 200px;min-width:0;max-width:100%}
  button,select,.actions a{min-height:44px}
  .actions a{display:flex;align-items:center}
  .cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,290px),1fr));gap:16px;margin-top:18px}
  section{padding:16px;border:1px solid var(--border);border-radius:12px;background:var(--panel)}
  article{padding-block:10px;border-top:1px solid var(--border)}
  h2{font-size:1rem;margin:0 0 12px}
  small{display:block;margin-top:4px}
</style>
