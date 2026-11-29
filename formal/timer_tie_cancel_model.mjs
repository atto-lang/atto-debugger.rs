// Source-free bounded model, not a runtime scheduler or replay driver.
import assert from 'node:assert/strict';
const initial = cancel => ({now:0, phase:[0,0], pending:[false,false], cancel, delivered:false, cleanup:[0,0], result:[0,0]});
// Phase 0 ready, 1 waiting, 2 runnable, 3 done, 4 cancelled.
function enabled(s, mutant='none') {
  if (s.now === 2) {
    if (s.cancel !== -1 && !s.delivered && mutant !== 'timer-before-control') return [`cancel:${s.cancel}`];
    const due = [0,1].filter(i => s.pending[i]);
    if (due.length) return [`timer:${mutant === 'reverse-tie' ? due.at(-1) : due[0]}`];
    if (s.cancel !== -1 && !s.delivered) return [`cancel:${s.cancel}`];
  }
  const runnable = [0,1].filter(i => s.phase[i] === 0 || s.phase[i] === 2).map(i => `run:${i}`);
  if (runnable.length) return runnable;
  return s.now === 0 && s.pending.some(Boolean) ? ['clock:2'] : [];
}
function step(s, action, mutant='none') {
  assert.ok(enabled(s,mutant).includes(action), 'disabled decision');
  const n = structuredClone(s);
  const [kind, arg] = action.split(':'); const i = Number(arg);
  if (kind === 'clock') n.now = i;
  if (kind === 'run') {
    if (s.phase[i] === 0) { n.phase[i] = 1; n.pending[i] = true; }
    else { n.phase[i] = 3; n.cleanup[i]++; n.result[i] = 21; }
  }
  if (kind === 'cancel') { n.delivered = true; n.phase[i] = 4; n.cleanup[i]++; }
  if (kind === 'timer') {
    n.pending[i] = false;
    if (s.phase[i] === 1 || mutant === 'stale-wake') n.phase[i] = 2;
  }
  return n;
}
function verifyEdge(s, action, n) {
  assert.ok(n.now >= s.now);
  if (action.startsWith('timer:')) {
    const i = Number(action.slice(6));
    assert.equal(s.now,2);
    assert.ok(s.cancel === -1 || s.delivered, 'timer before CONTROL');
    assert.equal(i,s.pending.findIndex(Boolean),'unstable tie order');
    if (s.phase[i] === 4) assert.equal(n.phase[i],4,'stale timer resurrected cancelled actor');
  }
  for (const i of [0,1]) assert.equal(n.cleanup[i], Number(n.phase[i] >= 3),'cleanup conservation');
}
function replay(cancel, log) {
  assert.ok(Array.isArray(log) && log.length <= 8);
  let s = initial(cancel);
  for (const action of log) { const n = step(s,action); verifyEdge(s,action,n); s=n; }
  assert.equal(enabled(s).length,0,'incomplete trace');
  assert.ok(s.phase.every(p=>p>=3));
  return s;
}
function explore(mutant='none') {
  const states=new Set(), edges=new Set(), traces=[];
  function walk(s,log) {
    assert.ok(log.length<=8);
    states.add(JSON.stringify(s));
    const actions=enabled(s,mutant);
    if (!actions.length) {
      assert.deepEqual(s.cleanup,[1,1]);
      assert.deepEqual(s.pending,[false,false]);
      assert.deepEqual(s.phase,[0,1].map(i=>i===s.cancel?4:3));
      assert.deepEqual(s.result,[0,1].map(i=>i===s.cancel?0:21));
      assert.deepEqual(replay(s.cancel,log),s);
      traces.push({cancel:s.cancel,log});
    }
    for (const a of actions) { const n=step(s,a,mutant); verifyEdge(s,a,n); edges.add(JSON.stringify([s,a,n])); walk(n,[...log,a]); }
  }
  for(const cancel of [-1,0,1]) walk(initial(cancel),[]);
  return {states:states.size,edges:edges.size,traces};
}
const r=explore();
for(const mutant of ['reverse-tie','timer-before-control','stale-wake']) assert.throws(()=>explore(mutant));
const t=r.traces.find(x=>x.cancel===0);
const swapped=[...t.log]; const a=swapped.indexOf('timer:0'), b=swapped.indexOf('timer:1'); [swapped[a],swapped[b]]=[swapped[b],swapped[a]];
for(const log of [t.log.slice(0,-1), [...t.log,'timer:0'],swapped]) assert.throws(()=>replay(t.cancel,log));
console.log(JSON.stringify({states:r.states,edges:r.edges,completeTraces:r.traces.length,mutantsRejected:3,invalidLogsRejected:3}));
