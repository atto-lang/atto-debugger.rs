const token=new URLSearchParams(location.hash.slice(1)).get('token')||'';
const api=(p,o={})=>fetch(p,{...o,headers:{'X-Atto-Debug-Token':token,'Content-Type':'application/json'}}).then(r=>r.json());
const $=id=>document.getElementById(id);
const esc=s=>String(s??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
// One argument of the command language, whatever characters it holds.
const quote=s=>'"'+String(s).replace(/[\\"]/g,'\\$&')+'"';
const base=f=>String(f).split('/').pop();
const plural=(n,one)=>n+' '+one+(n===1?'':'s');
let last=0,mode='control',stops=[],patches=[],shown=null,stopsDrawn='',instances='';

async function run(command){
  const r=await api('/api/cmd',{method:'POST',body:JSON.stringify({command})});
  const o=$('out');o.className=r.error||/^error:|ROLLED BACK/m.test(r.text||'')?'bad':'';
  o.textContent=r.error||r.text||'';
  await state();return r;
}

// ---- source and breakpoints
async function openSource(instance,file,line){
  const q=new URLSearchParams();if(instance)q.set('instance',instance);if(file)q.set('file',file);
  const r=await api('/api/source?'+q);
  const pick=$('file');
  pick.innerHTML=(r.files||[]).map(f=>`<option value="${esc(f)}">${esc(base(f))}</option>`).join('');
  pick.disabled=(r.files||[]).length<2;
  const view=$('source');
  if(!r.source){shown=null;view.innerHTML=`<p class="mute" style="padding:4px 10px">${esc(r.error||'This build has no source lines to stop at.')}</p>`;$('match').textContent='';return}
  shown={instance:r.source.instance,file:r.source.file};pick.value=shown.file;
  const m=r.source.matches_build;
  $('match').className=m===false?'bad':'mute';
  $('match').textContent=m===false?'This file changed after the program was compiled. Lines may not match.':m?'Matches the running build':'';
  const can=mode==='control';
  view.innerHTML=r.source.lines.map(l=>`<div class="src code" data-line="${l.line}">${l.breakable&&can
    ?`<button class="at" data-break="${l.line}" aria-pressed="false" aria-label="Breakpoint on line ${l.line}">${l.line}</button>`
    :`<span class="at">${l.line}</span>`}<span>${esc(l.text)}</span></div>`).join('');
  mark();if(line)reveal(line);
}
const reveal=line=>{const e=$('source').querySelector(`[data-line="${line}"]`);if(e)e.scrollIntoView({block:'center'})};
const breakpoint=line=>patches.find(p=>p.action.type==='break'&&p.instance===shown.instance&&p.lines.some(l=>l.file===shown.file&&l.line===line));
function mark(){
  if(!shown)return;
  for(const row of $('source').querySelectorAll('.src')){
    const line=Number(row.dataset.line),set=!!breakpoint(line);
    row.classList.toggle('set',set);
    row.classList.toggle('held',stops.some(s=>s.instance===shown.instance&&s.file===shown.file&&s.line===line));
    row.querySelector('button')?.setAttribute('aria-pressed',set);
  }
}
$('source').onclick=ev=>{
  const line=Number(ev.target.closest('[data-break]')?.dataset.break);if(!line)return;
  const set=breakpoint(line);if(set)return run('rm '+quote(set.id));
  const where=$('where').value.trim(),hold=Number($('hold').value)||30;
  run(`break ${quote(shown.file+':'+line)} hold ${Math.round(hold)}`+(where?' where '+quote(where):''));
};
$('file').onchange=ev=>openSource(shown?.instance,ev.target.value);
$('at').onchange=ev=>openSource(ev.target.value);

// ---- held threads
function drawStops(){
  const key=JSON.stringify(stops.map(s=>[s.instance,s.id]))+mode;
  if(key!==stopsDrawn){
    const fresh=stops.find(s=>!stopsDrawn.includes(JSON.stringify([s.instance,s.id])));
    stopsDrawn=key;
    $('stops').innerHTML=stops.map(s=>{
      const ref=esc(s.instance+'/'+s.id),vars=Object.entries(s.fields);
      return `<div class="held-thread"><h3>${esc(s.symbol)}, line ${s.line}</h3>
        <div class="mute">${esc(s.ctx.actor?'Actor '+s.ctx.actor:'Thread '+s.thread)} on ${esc(s.instance)}. Runs on in <span data-left="${ref}"></span> s.</div>
        ${vars.length?`<table><tr><th>Variable</th><th>Value</th></tr>${vars.map(([k,v])=>`<tr><td class=code>${esc(k)}</td><td class=code>${esc(JSON.stringify(v))}</td></tr>`).join('')}</table>`:'<p class=mute>No readable variables here.</p>'}
        <div class="row">${mode==='read_only'?'':`<button data-run="resume" data-ref="${ref}">Resume</button>`}
        ${mode==='control'?['over','into','out'].map(m=>`<button class="quiet" data-run="step" data-mode="${m}" data-ref="${ref}">Step ${m}</button>`).join(''):''}</div>
        <form class="eval" data-ref="${ref}"><input aria-label="Expression" placeholder="${esc(vars[0]?vars[0][0]+' == '+JSON.stringify(vars[0][1]):'ctx.actor')}"><button class="quiet">Evaluate</button></form>
        <div class="code" data-answer="${ref}"></div>
        <details ${s.stack.length<7?'open':''}><summary>Call stack (${s.stack.length})</summary><ol class="frames code">${s.stack.map(f=>`<li><button data-file="${esc(f.file)}" data-line="${f.line}" data-at="${esc(s.instance)}">${esc(f.symbol)} ${esc(base(f.file))}:${f.line}</button></li>`).join('')}</ol></details></div>`;
    }).join('')||'<p class="mute">No thread is held. Click a line number to set a breakpoint.</p>';
    if(fresh){if(shown&&shown.file===fresh.file&&shown.instance===fresh.instance)reveal(fresh.line);else openSource(fresh.instance,fresh.file,fresh.line)}
  }
  for(const s of stops){const e=[...document.querySelectorAll('[data-left]')].find(e=>e.dataset.left===s.instance+'/'+s.id);if(e)e.textContent=Math.ceil(s.resumes_in_ms/1000)}
}
$('stops').onclick=ev=>{
  const b=ev.target.closest('button');if(!b)return;
  if(b.dataset.file)openSource(b.dataset.at,b.dataset.file,Number(b.dataset.line));
  else if(b.dataset.run==='resume')run('resume '+quote(b.dataset.ref));
  else if(b.dataset.run==='step')run(`step ${quote(b.dataset.ref)} ${b.dataset.mode}`);
};
$('stops').onsubmit=async ev=>{
  ev.preventDefault();const f=ev.target,x=f.querySelector('input').value.trim();if(!x)return;
  const r=await api('/api/cmd',{method:'POST',body:JSON.stringify({command:`eval ${quote(f.dataset.ref)} ${x}`})});
  const a=[...document.querySelectorAll('[data-answer]')].find(e=>e.dataset.answer===f.dataset.ref);
  const text=r.error||r.text||'';if(a){a.className='code'+(r.error||text.startsWith('error:')?' bad':'');a.textContent=text}
};

// ---- instances, patches, boundaries
async function state(){
  const s=await api('/api/state');if(s.error)throw new Error(s.error);
  const inst=s.info.instances||[],up=inst.filter(i=>i.ok);
  const first=!instances;mode=s.mode;
  $('summary').textContent=inst.length+' instance(s)'+({read_only:' · read-only',observe:' · watching'}[mode]||'');
  $('clients').textContent=[...new Set(up.flatMap(i=>i.reply.clients||[]).map(c=>c.client+(c.controls?' (controls)':'')))].join(', ');
  $('inst').innerHTML='<tr><th>Instance</th><th>Profile</th><th>Breakpoints</th><th class=num>Armed</th><th class=num>Patches</th><th>JIT</th><th class=num>Dropped</th></tr>'+inst.map(i=>{
    if(!i.ok)return `<tr><td>${esc(i.instance)}</td><td colspan=6 class=bad>${esc(i.error)}</td></tr>`;
    const r=i.reply;return `<tr><td>${esc(i.instance)}<br><span class=mute>pid ${esc(r.build.pid)}</span></td><td>${esc(r.build.profile)}</td><td>${r.breakpoints_allowed?'allowed':'<span class=mute>off</span>'}</td><td class=num>${r.armed_sites}/${r.sites}</td><td class=num>${r.patches}</td><td>${r.jit.enabled?'on':'off'} (${r.jit.compiled_patches})</td><td class=num>${r.events_dropped}</td></tr>`}).join('');
  patches=(s.patches.instances||[]).filter(i=>i.ok).flatMap(i=>i.reply.patches.map(p=>({...p,instance:i.instance,lines:s.lines?.[i.instance]?.[p.id]||[]})));
  $('patches').innerHTML='<tr><th>Instance</th><th>Id</th><th>Action</th><th>Where</th><th class=num>Match/eval</th><th class=num>Emitted</th><th class=num>Passed while held</th><th class=num>Cohort-out</th><th class=num>TTL</th><th></th></tr>'+(patches.map(p=>`<tr><td>${esc(p.instance)}</td><td>${esc(p.id)}</td><td>${esc(p.action.type)}${p.state==='active'?'':` <span class=mute>${esc(p.state)}</span>`}</td><td class=code>${esc(p.lines.map(l=>base(l.file)+':'+l.line).slice(0,3).join(', '))}${p.when?`<br>when ${esc(p.when)}`:''}</td><td class=num>${p.matched}/${p.evaluated}</td><td class=num>${p.emitted}</td><td class=num>${p.passed_while_held||0}</td><td class=num>${p.outside_cohort}</td><td class=num>${Math.round(p.expires_in_ms/1000)}s</td><td>${mode==='control'?`<button class="quiet" data-remove="${esc(p.id)}">Remove</button>`:''}</td></tr>`).join('')||'<tr><td colspan=10 class=mute>no patches</td></tr>');
  stops=(s.stops.instances||[]).filter(i=>i.ok).flatMap(i=>i.reply.stops.map(x=>({...x,instance:i.instance})));
  const names=JSON.stringify(up.map(i=>i.instance));
  if(names!==instances){
    instances=names;$('at').innerHTML=up.map(i=>`<option>${esc(i.instance)}</option>`).join('');$('at').disabled=up.length<2;
    if(first)await openSource(up[0]?.instance);
  }
  mark();drawStops();
  let b='';for(const i of s.boundaries.instances||[]){if(!i.ok)continue;const r=i.reply.report;
    b+=`<p><b>${esc(i.instance)}</b> ${r.monitoring?'<span class=ok>monitoring</span>':'<span class=mute>off — run <code>boundaries on</code></span>'}</p>`;
    if(r.edges.length)b+='<table><tr><th>From</th><th>To</th><th class=num>Messages</th></tr>'+r.edges.map(e=>`<tr><td>${esc(e.from_supervisor)} <span class=mute>${esc(e.from_actor_type)}</span></td><td>${esc(e.to_supervisor)} <span class=mute>${esc(e.to_actor_type)}</span></td><td class=num>${e.messages}</td></tr>`).join('')+'</table>';
    if(r.restarts.length)b+='<table><tr><th>Supervisor</th><th>Actor</th><th class=num>Restarts</th><th class=num>Recent</th><th class=num>Escalations</th></tr>'+r.restarts.map(x=>`<tr><td>${esc(x.supervisor)}</td><td>${esc(x.actor_type)}</td><td class=num>${x.restarts}</td><td class=num>${x.recent}</td><td class=num>${x.escalations}</td></tr>`).join('')+'</table>';
    for(const f of r.findings)b+=`<p class=bad>${esc(f)}</p>`}
  $('bound').innerHTML=b;
}
$('patches').onclick=ev=>{const id=ev.target.closest('[data-remove]')?.dataset.remove;if(id)run('rm '+quote(id))};
async function events(){
  const r=await api('/api/events?after='+last);const el=$('events');
  const atEnd=el.scrollTop+el.clientHeight>=el.scrollHeight-4;
  for(const e of r.events){el.textContent+=`${e.instance}  ${e.text}\n`}
  last=r.last;if(el.textContent.length>200000)el.textContent=el.textContent.slice(-150000);
  if(atEnd)el.scrollTop=el.scrollHeight;
}
$('f').onsubmit=ev=>{ev.preventDefault();run($('cmd').value)};
// The next round starts after this one ends, so a slow process is not flooded.
async function tick(){
  try{await Promise.all([state(),events()])}catch(e){$('summary').textContent='error: '+e.message}
  setTimeout(tick,1000);
}
tick();
