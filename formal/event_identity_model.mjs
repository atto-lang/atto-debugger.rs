// Finite abstract consistency model; not compiled Rust or a runtime proof.
function verify(){
  const rows=[];
  for(const boot of [0,1])for(const build of [0,1])for(const map of [0,1])for(const seq of [0,1,3])rows.push({boot,build,map,seq});
  function admit(xs, mutation){
    const builds=new Map(), streams=new Map();let gaps=0;
    for(const x of xs){
      if(mutation!==1&&builds.has(x.build)&&builds.get(x.build)!==x.map)return null;
      const s=streams.get(x.boot);
      if(s){
        if(mutation!==2&&s.build!==x.build)return null;
        if(mutation!==3&&s.seq>=x.seq)return null;
        if(x.seq>s.seq+1&&mutation!==4)gaps++;
      }
      builds.set(x.build,x.map);streams.set(x.boot,x);
    }
    return [builds.size,streams.size,gaps];
  }
  function oracle(xs){
    let nbuild=0,nstream=0,gaps=0;
    for(const build of [0,1]){
      const maps=new Set(xs.filter(x=>x.build===build).map(x=>x.map));
      if(maps.size>1)return null;
      nbuild+=maps.size;
    }
    for(const boot of [0,1]){
      const group=xs.filter(x=>x.boot===boot);
      if(!group.length)continue;
      nstream++;
      if(new Set(group.map(x=>x.build)).size!==1)return null;
      for(let i=1;i<group.length;i++){
        if(group[i].seq<=group[i-1].seq)return null;
        if(group[i].seq-group[i-1].seq>1)gaps++;
      }
    }
    return [nbuild,nstream,gaps];
  }
  let accepted=0,rejected=0;const detected=[0,0,0,0];
  function walk(xs,remaining){
    if(xs.length){
      const expected=JSON.stringify(oracle(xs));
      if(JSON.stringify(admit(xs,0))!==expected)throw Error("reference mismatch");
      if(expected==="null")rejected++;else accepted++;
      for(let i=1;i<=4;i++)if(JSON.stringify(admit(xs,i))!==expected)detected[i-1]++;
    }
    if(remaining)for(const x of rows)walk([...xs,x],remaining-1);
  }
  walk([],3);
  if(accepted+rejected!==14424||detected.some(n=>!n))throw Error("incomplete model or surviving mutation");
  return {accepted,rejected,total:accepted+rejected,detected};
}
console.log(JSON.stringify(verify()));
