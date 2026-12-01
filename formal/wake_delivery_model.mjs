// Bounded synthetic delivery/retirement model, not a runtime implementation.
import assert from 'node:assert/strict';
const initial = () => ({gen:0, stopped:false, stage:0, loan:1, published:0, delivered:0, released:0});
// stage 0 transferred, 1 published, 2 consumed, 3 retired.
function edges(s, mutant) {
  const out=[];
  function add(action, patch) { out.push([action,{...s,...patch}]); }
  if (!s.stopped && s.stage===0) add('publish',{stage:1,published:s.published+1});
  if (s.stage===1 && mutant==='duplicate') add('republish',{published:s.published+1});
  if (!s.stopped && s.stage===1) add('deliver',{stage:2,loan:0,released:s.released+1,delivered:s.delivered+1});
  if (!s.stopped) add('stop',{stopped:true,stage:3,
    loan:mutant==='leak'?s.loan:0,released:s.released+(mutant==='leak'?0:s.loan)});
  if (s.stopped && mutant==='late-deliver') add('late-deliver',{delivered:s.delivered+1});
  if (s.stopped && s.gen===0) add('restart',{...initial(),gen:1});
  if (s.gen===1 && !s.stopped && s.stage===0) add('old-callback',mutant==='stale'?{stage:1,published:1}:{});
  return out;
}
function explore(mutant='none') {
  const q=[initial()], seen=new Set(q.map(JSON.stringify)), transitions=new Set();
  for(let i=0;i<q.length;i++) {
    const s=q[i];
    assert.equal(s.loan+s.released,1);
    assert.ok(s.published<=1 && s.delivered<=s.published && s.released<=1);
    assert.equal(s.loan, Number(s.stage<2));
    assert.equal(s.stopped,s.stage===3);
    if(s.stage===2) assert.equal(s.delivered,1);
    for(const [action,n] of edges(s,mutant)) {
      if(action==='old-callback') assert.deepEqual(n,s,'old generation affected live ticket');
      if(s.stopped && action!=='restart') assert.deepEqual(n,s,'stopped guest ran');
      if(action==='restart') {assert.equal(s.loan,0);assert.equal(s.released,1);}
      transitions.add(JSON.stringify([s,action,n]));
      const k=JSON.stringify(n);if(!seen.has(k)){seen.add(k);q.push(n);}
    }
  }
  assert.ok(q.some(s=>s.gen===1 && s.stage===2));
  assert.ok(q.some(s=>s.gen===1 && s.stopped));
  return {states:seen.size,transitions:transitions.size};
}
const result=explore();
for(const mutant of ['duplicate','leak','late-deliver','stale']) assert.throws(()=>explore(mutant),assert.AssertionError);
console.log(JSON.stringify({...result,mutantsRejected:4,scope:'atomic-synthetic'}));
