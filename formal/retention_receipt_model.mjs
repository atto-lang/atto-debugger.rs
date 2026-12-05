// Bounded abstract check of order-independent retention receipt aggregation.
function check(mutation=""){
 const domain=[0,2,3,7,9];
 function* perm(xs){if(!xs.length){yield [];return;}for(let i=0;i<xs.length;i++)for(const tail of perm(xs.filter((_,j)=>i!==j)))yield [xs[i],...tail];}
 let scenarios=0,orderings=0;
 for(let mask=0;mask<1<<domain.length;mask++){
   const rows=domain.filter((_,i)=>mask&(1<<i));
   for(const cutoff of domain)for(let limit=1;limit<=5;limit++){
     scenarios++;
     const expected=rows.filter(n=>n<=cutoff).slice(0,limit);
     for(const order of perm(expected)){
       orderings++;
       let count=0,first=null,last=null;
       for(const n of order){
         count++;
         first=mutation==="arrival_first"?(first??n):Math.min(first??n,n);
         last=mutation==="arrival_last"?n:Math.max(last??n,n);
       }
       if(mutation==="range_count"&&first!==null)count=last-first+1;
       if(count!==expected.length||first!==(expected[0]??null)||last!==(expected[expected.length-1]??null))throw Error("receipt mismatch");
     }
   }
 }
 return {scenarios,orderings};
}
function main(){
 const result=check();
 if(result.scenarios!==800||result.orderings!==1832)throw Error("unexpected coverage");
 const rejected=[];
 for(const m of ["arrival_first","arrival_last","range_count"]){
   let failure=null;try{check(m)}catch(e){failure=e.message}
   if(failure!=="receipt mismatch")throw Error("mutation mismatch "+m);
   rejected.push(m);
 }
 return {result,rejected};
}
console.log(JSON.stringify(main(),null,2));
