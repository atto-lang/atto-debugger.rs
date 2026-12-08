// Atomic, finite reference model for the one-keeper park protocol.
// Synthetic events only; no runtime, clock, descriptor or memory-order implementation.
import assert from 'node:assert/strict';
const initial = {phase:0, work:0, admitted:0, done:0, sticky:false};
// phase: 0 running, 1 published park intent, 2 parked.
function successors(s, mutant) {
  const out=[];
  const add=(action,patch)=>out.push([action,{...s,...patch}]);
  if(s.admitted<2) add('submit',{admitted:s.admitted+1,work:s.work+1,
    sticky:mutant==='lost-signal'&&s.phase===1?false:true});
  if(s.phase===0&&s.work>0&&mutant!=='no-dispatch') add('execute',{work:s.work-1,done:s.done+1});
  if(s.phase===0&&s.work===0) add('publish-park',{phase:1});
  if(s.phase===1) {
    if(s.sticky||s.work>0) add('abort-park',{phase:0,sticky:false});
    // Park intent is published under the same abstract lock as admission.
    if(!s.sticky&&s.work===0||mutant==='blind-park') add('park',{phase:2});
  }
  if(s.phase===2&&s.sticky) add('wake',{phase:0,sticky:false});
  if(mutant==='retry-wake'&&s.phase===2&&s.work>0) add('retry-wake',{});
  if(s.phase===0&&s.sticky) add('drain-signal',{sticky:false});
  return out;
}
function check(mutant='none') {
  const q=[initial], seen=new Set([JSON.stringify(initial)]), edges=[];
  // Once admission stops, every modeled scheduler step with pending work
  // must strictly decrease this natural-number rank. No stuttering or
  // arbitrarily delayed host progress is included in the model.
  const rank=s=>3*s.work+2*Number(s.phase!==0)+Number(s.sticky);
  let drainEdges=0,maxRank=0;
  for(let i=0;i<q.length;i++) {
    const s=q[i];
    assert.equal(s.admitted,s.work+s.done);
    assert.ok(s.phase!==2||s.work===0||s.sticky,'parked with work but no wake');
    const next=successors(s,mutant);
    if(s.work>0) {
      assert.ok(next.some(([a])=>a!=='submit'),'pending work has no drain step');
      maxRank=Math.max(maxRank,rank(s));
    }
    for(const [a,n] of next) {
      if(a==='submit'&&s.phase!==0) assert.ok(n.sticky,'submission without sticky wake');
      if(a==='park') assert.equal(s.work,0,'park despite queued work');
      if(s.work>0&&a!=='submit') {
        assert.ok(rank(n)<rank(s),'pending-work drain rank did not decrease');
        drainEdges++;
      }
      edges.push([JSON.stringify(s),JSON.stringify(n)]);
      const k=JSON.stringify(n);if(!seen.has(k)){seen.add(k);q.push(n);}
    }
  }
  // Existence of a path draining all admitted work after admission closes.
  // Exclude submission from the reverse reachability graph for this property.
  const can=new Set(q.filter(s=>s.work===0).map(JSON.stringify));
  let changed=true;while(changed){changed=false;for(const [a,b] of edges){
    if(JSON.parse(a).admitted===JSON.parse(b).admitted&&can.has(b)&&!can.has(a)){can.add(a);changed=true;}
  }}
  assert.equal(can.size,seen.size,'some state cannot drain without further submission');
  return {states:seen.size,transitions:edges.length,drainEdges,maxRank};
}
const r=check();for(const m of ['lost-signal','blind-park'])assert.throws(()=>check(m),assert.AssertionError);
assert.throws(()=>check('retry-wake'),/pending-work drain rank did not decrease/);
assert.throws(()=>check('no-dispatch'),/pending work has no drain step/);
console.log(JSON.stringify({...r,mutantsRejected:4,scope:'atomic-conditional-bounded-drain'}));
