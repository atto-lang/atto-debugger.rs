// Offline synthetic replay verifier. Does not execute a guest or authenticate records.
import assert from 'node:assert/strict';
import {readSync} from 'node:fs';

const LIMIT = 4096;
const DIGEST = /^[0-9a-f]{64}$/;
const initial = () => ({now:0, phase:[0,0], result:[0,0]});
const deadlines = [2,3];
function choices(s) {
  const wake = [0,1].filter(i=>s.phase[i]===1 && deadlines[i]<=s.now).map(i=>'wake:'+i);
  if (wake.length) return wake;
  const run = [0,1].filter(i=>s.phase[i]===0 || s.phase[i]===2).map(i=>'run:'+i);
  if (run.length) return run;
  const next = Math.min(...deadlines.filter((_,i)=>s.phase[i]===1));
  return Number.isFinite(next)?['clock:'+next]:[];
}
function transition(s, action) {
  const n = {now:s.now, phase:[...s.phase], result:[...s.result]};
  const [kind,arg]=action.split(':'); const i=Number(arg);
  if(kind==='clock') n.now=i;
  else if(kind==='wake') n.phase[i]=2;
  else if(n.phase[i]===0) n.phase[i]=1;
  else {n.phase[i]=3; n.result[i]=i===0?17:25;}
  return n;
}
function parse(text) {
  if(Buffer.byteLength(text)>LIMIT || !text.endsWith('\n') || text.includes('\r')) throw Error('invalid recording framing');
  const [header,...rows]=text.slice(0,-1).split('\n');
  const fields=header.split('\t');
  if(fields.length!==4 || fields[0]!=='scheduler-record-v0' || fields[1]!=='two-timer-v0' ||
     !DIGEST.test(fields[2]) || !DIGEST.test(fields[3])) throw Error('invalid recording identity');
  if(rows.length>10) throw Error('too many decisions');
  const decisions=rows.map((row,i)=>{
    const fields=row.split('\t');
    if(fields.length!==2 || fields[0]!==String(i) || !/^(run:[01]|wake:[01]|clock:[23])$/.test(fields[1]))
      throw Error('invalid decision row '+i);
    return fields[1];
  });
  return {identity:header, decisions};
}
function validate(record) {
  let s=initial();
  for(const [i,decision] of record.decisions.entries()) {
    if(!choices(s).includes(decision)) return {status:'invalid',ordinal:i,reason:'disabled-decision'};
    s=transition(s,decision);
  }
  if(s.phase.some(p=>p!==3)) return {status:'invalid',ordinal:record.decisions.length,reason:'incomplete'};
  assert.deepEqual(s.result,[17,25]);
  return {status:'valid'};
}
function compare(expected,observed) {
  if(expected.identity!==observed.identity) return {status:'identity-mismatch'};
  const a=validate(expected);
  if(a.status!=='valid') return {...a,side:'expected'};
  // First differing decision takes precedence, even when the candidate later fails.
  const b=validate(observed);
  for(let i=0;i<Math.max(expected.decisions.length,observed.decisions.length);i++){
    if(expected.decisions[i]!==observed.decisions[i]) return {status:'diverged',ordinal:i,
      observed_valid:b.status==='valid'};
  }
  return b.status==='valid'?{status:'match',decisions:expected.decisions.length}: {...b,side:'observed'};
}
function selfTest(){
  const header=['scheduler-record-v0','two-timer-v0','a'.repeat(64),'b'.repeat(64)].join('\t');
  const record=actions=>parse(header+'\n'+actions.map((x,i)=>i+'\t'+x+'\n').join(''));
  const a=['run:0','run:1','clock:2','wake:0','run:0','clock:3','wake:1','run:1'];
  const b=['run:1','run:0',...a.slice(2)];
  assert.deepEqual(compare(record(a),record(a)),{status:'match',decisions:8});
  assert.deepEqual(compare(record(a),record(b)),{status:'diverged',ordinal:0,observed_valid:true});
  assert.deepEqual(compare(record(a),record(a.slice(0,-1))),{status:'diverged',ordinal:7,observed_valid:false});
  assert.deepEqual(compare(record(a),record([...a,'run:0'])),{status:'diverged',ordinal:8,observed_valid:false});
  assert.deepEqual(validate(record(['clock:2',...a.slice(1)])),{status:'invalid',ordinal:0,reason:'disabled-decision'});
  assert.deepEqual(compare(record(a),{...record(a),identity:'other'}),{status:'identity-mismatch'});
  for(const invalid of [header+'\n01\trun:0\n',header+'\n0\trun:2\n',header+'\r\n',header+'\n'+'x'.repeat(LIMIT),header]) assert.throws(()=>parse(invalid));
  // Exhaust all possible single-decision substitutions, deletions and insertions.
  const alphabet=['run:0','run:1','wake:0','wake:1','clock:2','clock:3'];
  let cases=0;
  for(let i=0;i<a.length;i++){
    for(const x of alphabet) if(x!==a[i]){
      const n=[...a];n[i]=x;
      const r=compare(record(a),record(n));assert.equal(r.status,'diverged');assert.equal(r.ordinal,i);cases++;
    }
    const n=a.filter((_,j)=>j!==i);
    assert.equal(compare(record(a),record(n)).ordinal,i);cases++;
  }
  for(let i=0;i<=a.length;i++) for(const x of alphabet){
    const n=[...a.slice(0,i),x,...a.slice(i)];
    const first=a.findIndex((v,j)=>v!==n[j]);
    assert.equal(compare(record(a),record(n)).ordinal,first===-1?a.length:first);cases++;
  }
  console.log(JSON.stringify({singleEditCases:cases,fixture:'two-timer-v0',provenance:'unverified'}));
}
if(process.argv.slice(2).join(' ')==='--self-test') selfTest();
else if(process.argv.length===2){
  try{
    const buf=Buffer.alloc(LIMIT+1);let size=0;
    while(size<buf.length){const n=readSync(0,buf,size,buf.length-size,null);if(!n)break;size+=n;}
    if(size>LIMIT)throw Error('input exceeds limit');
    const input=new TextDecoder('utf-8',{fatal:true}).decode(buf.subarray(0,size));
    const parts=input.split('\n---\n');
    if(parts.length!==2)throw Error('expected two recordings');
    const result=compare(parse(parts[0]+'\n'),parse(parts[1]));
    console.log(JSON.stringify({...result,provenance:'unverified',guest_replay_certified:false}));
    if(result.status!=='match')process.exitCode=1;
  }catch(e){console.error('invalid recording: '+e.message);process.exitCode=2;}
}else{console.error('usage: node formal/replay_record_v0.mjs [--self-test]');process.exitCode=2;}
