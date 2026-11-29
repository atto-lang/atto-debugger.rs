// Finite offline retention/admission reference model. Not compiled SQLite adapter evidence.
function verify(mutation="") {
  const initial={water:[-1,-1],rows:[[],[]]};
  const key=s=>JSON.stringify(s);
  const actions=[];
  for(let i=0;i<2;i++){
    for(let n=0;n<3;n++){
      actions.push({kind:"ingest",batch:[[i,n]]});
      for(let j=0;j<2;j++)for(let m=0;m<3;m++)actions.push({kind:"ingest",batch:[[i,n],[j,m]]});
      for(let lim=1;lim<=2;lim++)actions.push({kind:"prune",i,n,lim});
    }
  }
  const queue=[initial], seen=new Set([key(initial)]);let checks=0, edges=0;
  for(let pos=0;pos<queue.length;pos++){
    const s=queue[pos];
    if(s.rows.flat().length>2)throw Error("quota");
    for(let i=0;i<2;i++){
      if(s.rows[i].some((v,j)=>v>s.water[i]||(j>0&&v<=s.rows[i][j-1])))throw Error("row ordering");
    }
    for(const a of actions){
      checks++;
      let t={water:[...s.water],rows:s.rows.map(r=>[...r])};
      if(a.kind==="prune"){
        let removed=0;
        t.rows[a.i]=t.rows[a.i].filter(n=>!(n<=a.n&&removed++<a.lim));
        if(mutation==="reset_watermark"&&!t.rows[a.i].length)t.water[a.i]=-1;
        if(t.water.some((v,i)=>v!==s.water[i]))throw Error("retention watermark");
        if(key(t.rows[1-a.i])!==key(s.rows[1-a.i]))throw Error("retention scope");
        const expected=s.rows[a.i].slice(Math.min(a.lim,s.rows[a.i].filter(n=>n<=a.n).length));
        if(key(t.rows[a.i])!==key(expected))throw Error("retention prefix");
      }else{
        let ok=true;
        for(const [i,n] of a.batch){
          if(n<=t.water[i]){ok=false;break;}
          t.water[i]=n;t.rows[i].push(n);
        }
        if(t.rows.flat().length>2&&mutation!=="ignore_quota")ok=false;
        if(!ok&&mutation!=="partial_commit")t=s;
        const per=[0,1].map(i=>a.batch.filter(x=>x[0]===i).map(x=>x[1]));
        const admissible=s.rows.flat().length+a.batch.length<=2&&per.every((ns,i)=>ns.every((n,j)=>n>(j?ns[j-1]:s.water[i])));
        const expected=admissible?{water:s.water.map((w,i)=>per[i].length?per[i][per[i].length-1]:w),rows:s.rows.map((r,i)=>r.concat(per[i]))}:s;
        if(key(t)!==key(expected))throw Error(admissible?"accepted batch mismatch":"atomic rejection");
      }
      if(t.water.some((v,i)=>v<s.water[i]))throw Error("watermark monotonicity");
      const k=key(t);if(k!==key(s)){edges++;if(!seen.has(k)){seen.add(k);queue.push(t);}}
    }
  }
  return {states:seen.size,edges,checks,actions:actions.length};
}
function main(){
  const result=verify();
  if(result.states!==73||result.edges!==508||result.checks!==3942||result.actions!==54)throw Error("graph mismatch");
  const negative={reset_watermark:"retention watermark",ignore_quota:"atomic rejection",partial_commit:"atomic rejection"};
  const rejected=[];
  for(const [mutation,expected] of Object.entries(negative)){
    let actual=null;try{verify(mutation)}catch(e){actual=e.message}
    if(actual!==expected)throw Error("mutation mismatch "+mutation);
    rejected.push({mutation,actual});
  }
  return {result,rejected};
}
console.log(JSON.stringify(main(),null,2));
