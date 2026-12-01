// Finite snapshot-pin reference, not Rust or SQLite execution.
function checkModel(){
 const keys=["u::f/0/site/0","u::f/0/site/1","v::f/0/site/0","v::f/0/site/1"];
 let n=0,accepted=0,absent=0,rejected=0;const detected=new Set();
 for(let mask=0;mask<16;mask++)for(let pin=0;pin<16;pin++)for(let flips=0;flips<4;flips++)for(let k=0;k<4;k++){
  const snapshot={facts:mask,manifest:0,config:0,sites:keys.filter((_,i)=>mask&(1<<i))};
  const expected={facts:pin,manifest:flips&1,config:(flips>>1)&1};
  const result=(skip)=> (skip!=="facts"&&snapshot.facts!==expected.facts)||(skip!=="manifest"&&snapshot.manifest!==expected.manifest)||(skip!=="config"&&snapshot.config!==expected.config)?"reject":snapshot.sites.includes(keys[k])?"present":"absent";
  const oracle=pin!==mask||flips!==0?"reject":mask&(1<<k)?"present":"absent";
  if(result()!==oracle)throw Error("oracle mismatch");
  n++;if(oracle==="reject")rejected++;else if(oracle==="present")accepted++;else absent++;
  for(const skip of ["facts","manifest","config"])if(result(skip)!==oracle)detected.add(skip);
 }
 if(detected.size!==3||n!==4096||accepted!==32||absent!==32||rejected!==4032)throw Error("unexpected domain");
 return {cases:n,present:accepted,absent,rejected,mutantsDetected:[...detected]};
}
console.log(JSON.stringify(checkModel()));
