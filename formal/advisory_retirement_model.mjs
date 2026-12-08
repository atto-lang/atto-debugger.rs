// Abstract interleaving model: two workers, two generations, atomic model transitions.
// Advisory samples are not writer admissions. Not a runtime memory-order proof.
function explore(mutation=""){
 const initial={phase:"dormant",generation:0,allocated:false,workers:[null,null]};
 const actions=["start","stop","finish","sample:0","sample:1","admit:0","admit:1","complete:0","complete:1","discard:0","discard:1"];
 const q=[initial],seen=new Set();let edges=0,checks=0;
 for(let i=0;i<q.length;i++){
   const s=q[i],key=JSON.stringify(s);if(seen.has(key))continue;seen.add(key);
   if((s.phase==="dormant")===s.allocated)throw Error("allocation phase");
   for(const w of s.workers)if(w?.stage==="writing"&&(!s.allocated||w.g!==s.generation))throw Error("writer lifetime");
   for(const a of actions){
     checks++;
     const n={...s,workers:[...s.workers]},[op,raw]=a.split(":"),id=Number(raw),w=s.workers[id];
     if(op==="start"&&s.phase==="dormant"&&s.generation<2){n.phase="active";n.generation++;n.allocated=true;}
     if(op==="stop"&&s.phase==="active")n.phase="retiring";
     if(op==="finish"&&s.phase==="retiring"&&(mutation==="early_release"||!s.workers.some(w=>w?.stage==="writing"))){n.phase="dormant";n.allocated=false;}
     if(op==="sample"&&s.phase==="active"&&!w)n.workers[id]={stage:"sampled",g:s.generation};
     if(op==="admit"&&w?.stage==="sampled"&&(s.phase==="active"||mutation==="late_admission"&&s.phase==="retiring")&&(w.g===s.generation||mutation==="stale_sample"))n.workers[id]={stage:"writing",g:w.g};
     if(op==="complete"&&w?.stage==="writing")n.workers[id]=null;
     if(op==="discard"&&w?.stage==="sampled")n.workers[id]=null;
     if(op==="admit"&&n.workers[id]?.stage==="writing"&&w?.stage==="sampled"&&(s.phase!=="active"||w.g!==s.generation))throw Error("admission fence");
     if(JSON.stringify(n)!==key){edges++;q.push(n);}
   }
 }
 return {states:seen.size,edges,checks};
}
function main(){
 const result=explore();
 if(result.states!==64||result.edges!==159||result.checks!==704)throw Error("graph mismatch");
 const negative={early_release:"writer lifetime",late_admission:"admission fence",stale_sample:"admission fence"};
 const rejected=[];
 for(const [mutation,expected] of Object.entries(negative)){
   let actual=null;try{explore(mutation)}catch(e){actual=e.message}
   if(actual!==expected)throw Error("negative control mismatch: "+mutation);
   rejected.push({mutation,actual});
 }
 return {result,rejected};
}
console.log(JSON.stringify(main(), null, 2));
