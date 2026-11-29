// Bounded abstract model; not Rust execution or concurrency proof.
// Two generations, two sessions, capacity two, loss capped at two.
function runModel() {
  const LIMIT=2, CAP=2;
  const actions=["start","stop","expire","take",...Array.from({length:LIMIT+1},(_,i)=>["attach:"+i,"record:"+i,"detach:"+i]).flat()];
  const initial={phase:"disabled",generation:0,session:0,used:0,lost:0,receipt:null};
  const same=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
  function step(s,a,mutation) {
    const n={...s}; const [op,raw]=a.split(":"); const id=Number(raw);
    function retire() {
      n.phase="listening"; n.receipt={session:n.session,used:n.used,lost:n.lost};
      if(mutation!=="retain_buffer"){n.used=0;n.lost=0;}
    }
    if(op==="start"&&s.phase==="disabled"&&s.generation<LIMIT){n.phase="listening";n.generation++;}
    if(op==="attach"&&s.phase==="listening"&&(!s.receipt||mutation==="ignore_receipt")&&s.session<LIMIT&&id===s.generation){n.session++;n.phase="attached";}
    if(op==="record"&&s.phase==="attached"&&(id===s.session||mutation==="stale_record")&&s.lost<2){if(s.used<CAP)n.used++;else n.lost++;}
    if((op==="detach"&&id===s.session||op==="expire"&&mutation!=="ignore_expiry")&&s.phase==="attached")retire();
    if(op==="stop"&&s.phase!=="disabled"){if(s.phase==="attached")retire();n.phase="disabled";}
    if(op==="take")n.receipt=null;
    return n;
  }
  function check(mutation) {
    const queue=[initial],seen=new Set();let edges=0,checks=0;
    for(let i=0;i<queue.length;i++){
      const s=queue[i],key=JSON.stringify(s);if(seen.has(key))continue;seen.add(key);
      if(s.used>CAP||s.phase!=="attached"&&(s.used!==0||s.lost!==0)||s.phase==="attached"&&s.receipt)throw Error("storage/receipt isolation");
      for(const a of actions){
        checks++;const n=step(s,a,mutation),[op,raw]=a.split(":"),id=Number(raw);
        if(op==="record"&&id!==s.session&&!same(s,n))throw Error("stale record");
        if(s.phase==="attached"&&["stop","expire"].includes(op)&&n.phase==="attached")throw Error("retirement");
        if(s.receipt&&op!=="take"&&!same(s.receipt,n.receipt))throw Error("receipt conservation");
        if(s.phase==="attached"&&n.phase!=="attached"&&(!n.receipt||n.receipt.used!==s.used||n.receipt.lost!==s.lost))throw Error("loss conservation");
        if(!same(s,n)){edges++;queue.push(n);}
      }
    }
    return {states:seen.size,edges,checks};
  }
  const result=check("");
  if(!same(result,{states:73,edges:160,checks:949}))throw Error("unexpected graph");
  const negatives={retain_buffer:"storage/receipt isolation",ignore_receipt:"storage/receipt isolation",stale_record:"stale record",ignore_expiry:"retirement"};
  const rejected=[];
  for(const [mutation,expected] of Object.entries(negatives)){
    let reason=null;try{check(mutation);}catch(e){reason=e.message;}
    if(reason!==expected)throw Error("unexpected negative control: "+mutation+" "+reason);
    rejected.push({mutation,reason});
  }
  return {result,rejected};
}
console.log(JSON.stringify(runModel(), null, 2));
