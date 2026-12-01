// Independent finite reference model for offline summary grouping.
// Does not execute Rust or establish runtime/compiler conformance.
function model() {
  const alphabet=[];
  for(const boot of [0,1]) for(const seq of [0,1,3]) for(const incarnation of [0,1]) alphabet.push({boot,seq,incarnation});
  let total=0,accepted=0,rejected=0;
  function scan(xs) {
    const latest=new Map(), actors=new Set(); let gaps=0;
    for(const x of xs) {
      const p=latest.get(x.boot);
      if(p!==undefined&&x.seq<=p)return null;
      if(p!==undefined&&x.seq-p>1)gaps++;
      latest.set(x.boot,x.seq);
      actors.add(`${x.boot}:${x.incarnation}`);
    }
    return [latest.size,actors.size,gaps];
  }
  function oracle(xs) {
    let streams=0,actors=0,gaps=0;
    for(const boot of [0,1]) {
      const group=xs.filter(x=>x.boot===boot);
      if(!group.length)continue;
      streams++;
      for(let i=1;i<group.length;i++) {
        if(group[i].seq<=group[i-1].seq)return null;
        if(group[i].seq>group[i-1].seq+1)gaps++;
      }
      for(const inc of [0,1]) if(group.some(x=>x.incarnation===inc))actors++;
    }
    return [streams,actors,gaps];
  }
  function walk(xs,remaining) {
    if(xs.length) {
      total++;
      const a=scan(xs),b=oracle(xs);
      if(JSON.stringify(a)!==JSON.stringify(b))throw Error("reference mismatch");
      if(a===null)rejected++;else accepted++;
    }
    if(remaining)for(const x of alphabet)walk([...xs,x],remaining-1);
  }
  walk([],4);
  if(total!==22620||total!==accepted+rejected||!accepted||!rejected)throw Error("enumeration mismatch");
  return {total,accepted,rejected};
}
console.log(JSON.stringify(model()));
