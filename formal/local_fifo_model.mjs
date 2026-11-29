// Bounded abstract FIFO differential model; not compiled runtime evidence.
function verifyRing(mutation="") {
  const maxSteps=8;
  let checks=0, configs=0;
  for(let cap=0;cap<=3;cap++){
    const q=[{slots:Array(cap).fill(null),head:0,len:0,queue:[],pushed:0,popped:0,dropped:0,depth:0}],seen=new Set();
    for(let i=0;i<q.length;i++){
      const s=q[i], key=JSON.stringify(s);if(seen.has(key))continue;seen.add(key);configs++;
      if(s.len!==s.queue.length||s.len>cap||s.slots.filter(x=>x!==null).length!==s.len||s.pushed!==s.popped+s.dropped+s.len)throw Error("conservation");
      for(let j=0;j<s.len;j++)if(s.slots[(s.head+j)%cap]!==s.queue[j])throw Error("fifo");
      if(s.depth===maxSteps)continue;
      for(const op of ["push0","push1","pop"]){
        checks++;const n={...s,slots:[...s.slots],queue:[...s.queue],depth:s.depth+1};
        if(op.startsWith("push")){
          const v=Number(op.slice(4));n.pushed++;
          if(n.queue.length===cap){
            n.dropped++;
            if(mutation==="overwrite"&&cap)n.slots[n.head]=v;
          }else{
            n.queue.push(v);
            const remaining=cap-n.head;let tail=n.len>=remaining?n.len-remaining:n.head+n.len;
            if(mutation==="wrong_tail")tail=n.len;
            n.slots[tail]=v;n.len++;
          }
        }else if(n.queue.length){
          const expected=n.queue.shift(), actual=n.slots[n.head];
          if(actual!==expected)throw Error("pop mismatch");
          if(mutation!=="retain")n.slots[n.head]=null;
          n.head=n.head===cap-1?0:n.head+1;n.len--;n.popped++;
          if(mutation==="lose_drained")n.popped--;
        }
        q.push(n);
      }
    }
  }
  return {configs,checks};
}
function main(){
  const result=verifyRing();
  if(result.configs!==1036||result.checks!==2130)throw Error("unexpected graph size");
  const negative={overwrite:"fifo",wrong_tail:"fifo",retain:"conservation",lose_drained:"conservation"};
  const rejected=[];
  for(const [mutation,expected] of Object.entries(negative)){
    let actual=null;try{verifyRing(mutation)}catch(e){actual=e.message}
    if(actual!==expected)throw Error("negative control mismatch: "+mutation);
    rejected.push({mutation,actual});
  }
  return {result,rejected};
}
console.log(JSON.stringify(main(),null,2));
