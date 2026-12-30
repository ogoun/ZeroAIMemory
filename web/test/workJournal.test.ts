import { test } from 'node:test';
import assert from 'node:assert/strict';
import {workState} from '../src/lib/workJournal.ts';
import type {SessionSnapshot} from '../src/lib/api.ts';

const id='01MB4CW6BFERBT6QVYY7N3JW1E';
const run='01a2b9a6-0e75-719f-88a5-fe19192a2b76';
const session='za-0011223344556677-'+run;
function snapshot(state:string){
  return {agent:'zero-agent',session_id:session,taken_at:'2026-12-30T12:00:00Z',
    data:{compact_summary:['Next Continue','Work '+run+' previous s:'+session+' · '+state+' · turn 3',
      'Work task k:'+id+' · observed revision 12','Goal Context'].join('\n')}} as SessionSnapshot;
}
test('attention follows the last agent checkpoint for this task only',()=>{
  const snap=snapshot('paused needs_input');
  assert.equal(workState(snap,id)?.waiting,true);
  assert.equal(workState(snap,'k:'+id)?.subject,'Context');
  assert.equal(workState(snap,'other'),undefined);
  assert.equal(workState({...snap,agent:'other'}),undefined);
  assert.equal(workState(snapshot('running '),id)?.waiting,false);
  assert.equal(workState(snapshot('paused needs_approval'),id)?.approval,true);
  assert.equal(workState(snapshot('paused privacy'),id)?.waiting,false);
  assert.equal(workState(snapshot('done '),id)?.next,'Continue');
});
