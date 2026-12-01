// Bounded sequential transaction model, not Rust or SQLite concurrency proof.
function model(){
 const seen=new Set(),queue=[0];let checks=0,accepted=0,rejected=0;const mutants=[0,0,0];const cap=4;
 while(queue.length){const n=queue.shift();if(seen.has(n))continue;seen.add(n);
  for(let batch=1;batch<=5;batch++)for(const conflict of [false,true]){
   const oracle=n+batch<=cap&&!conflict?n+batch:n;
   const actual=batch<=cap-n&&!conflict?n+batch:n;
   if(actual!==oracle||actual>cap)throw Error("quota invariant");
   checks++;if(actual===n)rejected++;else accepted++;
   const alternatives=[batch<=cap-n?n+batch:n,!conflict?n+batch:n,batch<=cap-n&&!conflict?n+batch:Math.min(cap,n+1)];
   alternatives.forEach((x,i)=>{if(x!==oracle)mutants[i]++});
   if(!seen.has(actual))queue.push(actual);
  }
 }
 if(seen.size!==5||checks!==50||mutants.some(n=>!n))throw Error("coverage");
 return {states:seen.size,checks,accepted,rejected,mutants};
}
console.log(JSON.stringify(model()));
