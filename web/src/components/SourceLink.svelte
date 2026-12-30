<script lang="ts">
  import {ApiError, getNode, getEntry, listSpaces, spaceRef} from '../lib/api';
  import {JOURNAL_OF_KIND, entryRef} from '../lib/journals';
  import {go, type Route} from '../lib/router';
  let {user,ref,onexpired}:{user:string;ref:string;onexpired:()=>void}=$props();
  let failed=$state(false);
  $effect(()=>{
    const owner=user, [kind,id]=ref.split(':');
    let active=true;
    async function resolve(){
      const item=kind==='n'?(await getNode(owner,id)).node:await getEntry(owner,id);
      const spaces=await listSpaces(owner);
      if(!active)return;
      const s=spaces.spaces.find(s=>s.id===item.space_id);
      if(!s||item.id!==id||kind!=='n'&&entryRef(item.kind,id)!==ref)throw Error();
      const space=spaceRef(s);
      const target:Route=kind==='n'?{name:'node',user:owner,space,node:id,anchor:null}
        :{name:'journal',user:owner,space,journal:JOURNAL_OF_KIND[item.kind],entry:id};
      go(target,{replace:true});
    }
    failed=false;
    resolve().catch(e=>{
      if(!active)return;
      if(e instanceof ApiError&&e.status===401)onexpired();
      else failed=true;
    });
    return ()=>{active=false};
  });
</script>
<p role="status">{failed?'Запись недоступна для текущего пользователя.':'Проверяем доступ к источникам…'}</p>
