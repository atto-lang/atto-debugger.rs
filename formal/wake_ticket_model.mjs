// Source-free atomic reference model, not a production scheduler or memory-order proof.
import assert from 'node:assert/strict';
const sources = ['explicit', 'timer', 'io', 'cancel'];
const outcome = {explicit:'ready-explicit',timer:'ready-deadline',io:'ready-io',cancel:'cancelled'};
const fresh = generation => ({generation, winner:null, publications:0, loans:1, releases:0});
function signal(ticket, generation, source, mutant='none') {
  if (generation !== ticket.generation && mutant !== 'stale') return;
  if (ticket.winner !== null && mutant !== 'duplicate') return;
  ticket.winner = mutant === 'wrong' ? 'ready-io' : outcome[source];
  ticket.publications++;
  if (mutant !== 'leak') { ticket.loans--; ticket.releases++; }
}
function check(t, first) {
  assert.equal(t.winner, first === null ? null : outcome[first]);
  assert.equal(t.publications, Number(first !== null));
  assert.equal(t.releases, Number(first !== null));
  assert.equal(t.loans, Number(first === null));
}
function* permutations(items) {
  if (!items.length) { yield []; return; }
  for (let i=0;i<items.length;i++) {
    for (const rest of permutations(items.filter((_,j)=>j!==i))) yield [items[i], ...rest];
  }
}
function explore(mutant='none') {
  let interleavings=0, restartCases=0;
  const events = [0,1].flatMap(domain=>sources.map(source=>({domain,source})));
  for (const order of permutations(events)) {
    const tickets=[fresh(1),fresh(1)], first=[null,null];
    for (const {domain,source} of order) {
      first[domain] ??= source;
      signal(tickets[domain],1,source,mutant);
      for (const d of [0,1]) check(tickets[d],first[d]);
    }
    interleavings++;
  }
  for (const oldOrder of permutations(sources)) {
    const old=fresh(1);
    for (const source of oldOrder) signal(old,1,source,mutant);
    check(old,oldOrder[0]);
    for (const newOrder of permutations(sources)) {
      for (const stale of sources) {
        // Each stale source is injected before the first new-generation completion.
        const next=fresh(2);
        signal(next,1,stale,mutant); check(next,null);
        for (const source of newOrder) { signal(next,2,source,mutant); check(next,newOrder[0]); }
        check(old,oldOrder[0]);
        restartCases++;
      }
    }
  }
  return {interleavings,restartCases};
}
const result=explore();
assert.deepEqual(result,{interleavings:40320,restartCases:2304});
for(const mutant of ['duplicate','stale','leak','wrong']) assert.throws(()=>explore(mutant),assert.AssertionError);
console.log(JSON.stringify({...result,mutantsRejected:4,scope:'atomic-reference-only'}));
