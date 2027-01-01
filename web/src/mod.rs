//! `atto-debug web`: local web console for one or many attached instances.
//!
//! Binds loopback only. Every API call must carry the per-launch token (the
//! printed URL carries it in the fragment, which browsers never send to other
//! sites) and a loopback `Host` header, blocking CSRF and DNS rebinding.

use crate::commands::{self, Cmd};
use maud::{html, Markup, PreEscaped};
use crate::fleet::{Fleet, Rollout};
use crate::ops;
use atto_debug_proto::Request;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct State {
    fleet: Mutex<Fleet>,
    events: Mutex<(u64, VecDeque<Value>)>,
    token: String,
    read_only: bool,
    plan: Rollout,
}

fn token_from_entropy(mut source: impl Read) -> std::io::Result<String> {
    let mut buf = [0u8; 16];
    source.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn random_token() -> std::io::Result<String> {
    token_from_entropy(std::fs::File::open("/dev/urandom")?)
}

#[cfg(test)]
mod entropy_tests {
    use super::*;
    #[test]
    fn token_generation_fails_closed_on_short_entropy() {
        for n in 0..16 {
            assert!(token_from_entropy(&[0u8; 16][..n]).is_err());
        }
        assert_eq!(token_from_entropy(&[0x5au8; 16][..]).unwrap(), "5a".repeat(16));
    }
}

pub fn serve(fleet: Fleet, port: u16, read_only: bool, plan: Rollout, on_ready: impl FnOnce(String)) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let state = Arc::new(State { fleet: Mutex::new(fleet), events: Mutex::new((0, VecDeque::new())), token: random_token().map_err(|e| format!("secure entropy unavailable: {e}"))?, read_only, plan });
    on_ready(format!("http://{addr}/#token={}", state.token));
    {
        let st = state.clone();
        std::thread::spawn(move || {
            let mut cursors = HashMap::new();
            let mut last_ping = std::time::Instant::now();
            loop {
                if last_ping.elapsed() >= crate::fleet::HEARTBEAT {
                    st.fleet.lock().unwrap().broadcast(&Request::Ping);
                    last_ping = std::time::Instant::now();
                }
                let evs = st.fleet.lock().unwrap().poll(&mut cursors, 0);
                if !evs.is_empty() {
                    let mut g = st.events.lock().unwrap();
                    for (inst, e) in evs {
                        g.0 += 1;
                        let n = g.0;
                        g.1.push_back(json!({"n": n, "instance": inst, "event": e, "text": crate::render::event(&e)}));
                        while g.1.len() > 2000 { g.1.pop_front(); }
                    }
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        });
    }
    for stream in listener.incoming().flatten() {
        let st = state.clone();
        std::thread::spawn(move || { let _ = handle(&st, stream); });
    }
    Ok(())
}

fn respond(mut s: &TcpStream, code: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    write!(s, "HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\r\nConnection: close\r\n\r\n", body.len())?;
    s.write_all(body)
}

fn handle(st: &State, stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut r = BufReader::new(&stream);
    let mut line = String::new();
    if (&mut r).take(8193).read_line(&mut line)? > 8192 || !line.ends_with('\n') {
        return respond(&stream, "431 Request Header Fields Too Large", "text/plain", b"invalid request line");
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("/").to_string());
    let mut headers = HashMap::new();
    let mut remaining = 32 * 1024u64;
    loop {
        let mut h = String::new();
        let n = (&mut r).take(remaining.min(8192) + 1).read_line(&mut h)?;
        if n == 0 || n as u64 > remaining || n > 8192 || !h.ends_with('\n') { return respond(&stream, "431 Request Header Fields Too Large", "text/plain", b"invalid header budget"); }
        remaining -= n as u64;
        if h == "\r\n" || h == "\n" { break; }
        let Some((k, v)) = h.split_once(':') else { return respond(&stream, "400 Bad Request", "text/plain", b"invalid header"); };
        if headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string()).is_some() { return respond(&stream, "400 Bad Request", "text/plain", b"duplicate header"); }
        if headers.len() > 64 { return respond(&stream, "431 Request Header Fields Too Large", "text/plain", b"too many headers"); }
    }
    if headers.contains_key("transfer-encoding") { return respond(&stream, "400 Bad Request", "text/plain", b"transfer encoding unsupported"); }
    let host = headers.get("host").map(String::as_str).unwrap_or("");
    let host_name = host.rsplit_once(':').map_or(host, |(h, _)| h);
    if !matches!(host_name, "127.0.0.1" | "localhost" | "[::1]") {
        return respond(&stream, "403 Forbidden", "text/plain", b"loopback Host required");
    }
    let len: usize = match headers.get("content-length") {
        None => 0,
        Some(v) => match v.parse() { Ok(n) => n, Err(_) => return respond(&stream, "400 Bad Request", "text/plain", b"invalid content length") },
    };
    if len > 64 * 1024 { return respond(&stream, "413 Payload Too Large", "text/plain", b"too large"); }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;

    if method == "GET" && (path == "/" || path == "/index.html") {
        return respond(&stream, "200 OK", "text/html; charset=utf-8", render_page(st.read_only).as_bytes());
    }
    if !path.starts_with("/api/") { return respond(&stream, "404 Not Found", "text/plain", b"not found"); }
    // Constant-time token comparison (length-independent fold).
    let supplied = headers.get("x-atto-debug-token").map(String::as_str).unwrap_or("");
    let mut diff = (supplied.len() != st.token.len()) as u8;
    for (a, b) in supplied.bytes().zip(st.token.bytes()) { diff |= a ^ b; }
    if diff != 0 {
        return respond(&stream, "401 Unauthorized", "application/json", br#"{"error":"missing or bad token"}"#);
    }
    let json_ok = |v: Value| respond(&stream, "200 OK", "application/json", v.to_string().as_bytes());
    match (method.as_str(), path.split('?').next().unwrap_or("")) {
        ("GET", "/api/state") => {
            let mut f = st.fleet.lock().unwrap();
            let mut sink = |_l: String| {};
            let info = ops::exec_json(&mut f, Request::Info, &st.plan, &mut sink);
            let patches = ops::exec_json(&mut f, Request::Patches, &st.plan, &mut sink);
            let boundaries = ops::exec_json(&mut f, Request::Boundaries, &st.plan, &mut sink);
            json_ok(json!({"info": info, "patches": patches, "boundaries": boundaries, "read_only": st.read_only}))
        }
        ("GET", "/api/events") => {
            let after: u64 = path.split_once("after=").and_then(|(_, v)| v.split('&').next()?.parse().ok()).unwrap_or(0);
            let g = st.events.lock().unwrap();
            let evs: Vec<&Value> = g.1.iter().filter(|e| e["n"].as_u64().unwrap_or(0) > after).collect();
            json_ok(json!({"events": evs, "last": g.0}))
        }
        ("POST", "/api/cmd") => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            let cmd = v["command"].as_str().unwrap_or("");
            let parsed = commands::parse(cmd);
            let out = match parsed {
                Ok(Cmd::Control(cmd)) => {
                    if st.read_only { json!({"error":"console is read-only"}) }
                    else {
                        let mut f = st.fleet.lock().unwrap();
                        match ops::breakpoint(&mut f, cmd) {
                            Ok(v) => json!({"text":v.to_string()}),
                            Err(e) => json!({"error":e}),
                        }
                    }
                }
                Ok(Cmd::Resolve(file, line)) => {
                    let mut f = st.fleet.lock().unwrap();
                    json!({"text": ops::resolve(&mut f, &file, line).to_string()})
                }
                Ok(Cmd::Req(req)) => {
                    if st.read_only && ops::is_mutation(&req) {
                        json!({"error": "console is read-only (restart without --read-only to change running processes)"})
                    } else {
                        let mut f = st.fleet.lock().unwrap();
                        json!({"text": ops::exec_text(&mut f, req, &st.plan)})
                    }
                }
                Ok(Cmd::Help) => json!({"text": commands::HELP}),
                Ok(_) => json!({"text": "use the events pane to follow"}),
                Err(e) => json!({"error": e}),
            };
            json_ok(out)
        }
        _ => respond(&stream, "404 Not Found", "text/plain", b"not found"),
    }
}

/// Server-rendered console page (maud). The read-only badge is rendered
/// server-side from `State::read_only`; live tables still poll the
/// token-gated API client-side, as before.
fn render_page(read_only: bool) -> String {
    let markup: Markup = html! {
        (maud::DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width,initial-scale=1";
                title { "atto debug" }
                style { (PreEscaped(CSS)) }
            }
            body {
                header {
                    h1 { "atto debug" }
                    span id="summary" { "connecting…"
                        @if read_only { " · read-only" }
                    }
                }
                main {
                    section class="wide" {
                        h2 { "Command" }
                        form id="f" {
                            input id="cmd" autocomplete="off" placeholder="trace fn:Worker.* where \"attempt >= 2\" cohort pct:5 ttl 120   ·   help" {}
                            button { "Run" }
                        }
                        pre id="out" class="mute" { "Commands run on every attached instance. Patches roll out with the configured stages and roll back on failure." }
                    }
                    section { h2 { "Instances" } table id="inst" {} }
                    section { h2 { "Patches" } table id="patches" {} }
                    section { h2 { "Supervisor boundaries" } div id="bound" {} }
                    section { h2 { "Events" } pre id="events" {} }
                }
                script { (PreEscaped(JS)) }
            }
        }
    };
    markup.into_string()
}

const CSS: &str = r##":root{--bg:#fbfbfa;--fg:#1d1d1b;--mute:#6b6b66;--line:#e4e3df;--card:#fff;--acc:#2f5bd3;--bad:#b3261e;--ok:#1e7a46;color-scheme:light dark}
@media (prefers-color-scheme:dark){:root{--bg:#161615;--fg:#ecebe7;--mute:#9a9993;--line:#2c2c2a;--card:#1d1d1c;--acc:#7c9cff;--bad:#ff8a80;--ok:#6fd49b}}
*{box-sizing:border-box}body{margin:0;font:14px/1.45 system-ui,-apple-system,sans-serif;background:var(--bg);color:var(--fg)}
header{display:flex;gap:16px;align-items:baseline;padding:14px 20px;border-bottom:1px solid var(--line)}
h1{font-size:16px;margin:0}header span{color:var(--mute)}
main{display:grid;grid-template-columns:repeat(auto-fit,minmax(420px,1fr));gap:16px;padding:16px 20px}
section{background:var(--card);border:1px solid var(--line);border-radius:8px;padding:12px 14px;min-width:0;overflow-x:auto}
h2{font-size:13px;text-transform:uppercase;letter-spacing:.04em;color:var(--mute);margin:0 0 8px}
table{width:100%;border-collapse:collapse;font-size:13px}td,th{text-align:left;padding:4px 6px;border-bottom:1px solid var(--line);vertical-align:top}
th{color:var(--mute);font-weight:500}.num{text-align:right;font-variant-numeric:tabular-nums}
pre{font:12px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace;margin:0;white-space:pre-wrap;word-break:break-word}
#events{height:340px;overflow:auto}#out{max-height:260px;overflow:auto}
form{display:flex;gap:8px;margin-bottom:8px}input{flex:1;font:13px ui-monospace,Menlo,monospace;padding:7px 9px;border:1px solid var(--line);border-radius:6px;background:var(--bg);color:var(--fg)}
button{font:inherit;padding:6px 12px;border-radius:6px;border:1px solid var(--acc);background:var(--acc);color:#fff;cursor:pointer}
.bad{color:var(--bad)}.ok{color:var(--ok)}.wide{grid-column:1/-1}.mute{color:var(--mute)}"##;
const JS: &str = r##"const token=new URLSearchParams(location.hash.slice(1)).get('token')||'';
const api=(p,o={})=>fetch(p,{...o,headers:{'X-Atto-Debug-Token':token,'Content-Type':'application/json'}}).then(r=>r.json());
const esc=s=>String(s??'').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
let last=0;
async function state(){
  const s=await api('/api/state');
  const inst=s.info.instances||[];
  document.getElementById('summary').textContent=inst.length+' instance(s)'+(s.read_only?' · read-only':'');
  document.getElementById('inst').innerHTML='<tr><th>instance</th><th>profile</th><th class=num>armed</th><th class=num>patches</th><th>jit</th><th class=num>dropped</th></tr>'+inst.map(i=>{
    if(!i.ok) return `<tr><td>${esc(i.instance)}</td><td colspan=5 class=bad>${esc(i.error)}</td></tr>`;
    const r=i.reply;return `<tr><td>${esc(i.instance)}</td><td>${esc(r.build.profile)}</td><td class=num>${r.armed_sites}/${r.sites}</td><td class=num>${r.patches}</td><td>${r.jit.enabled?'on':'off'} (${r.jit.compiled_patches})</td><td class=num>${r.events_dropped}</td></tr>`}).join('');
  const rows=[];for(const i of s.patches.instances||[]){if(!i.ok)continue;for(const p of i.reply.patches)rows.push(`<tr><td>${esc(i.instance)}</td><td>${esc(p.id)}</td><td>${esc(p.action.type)}</td><td>${esc(p.state)}</td><td>${esc(p.tier)}</td><td class=num>${p.matched}/${p.evaluated}</td><td class=num>${p.emitted}</td><td class=num>${p.outside_cohort}</td><td class=num>${Math.round(p.expires_in_ms/1000)}s</td></tr>`)}
  document.getElementById('patches').innerHTML='<tr><th>instance</th><th>id</th><th>action</th><th>state</th><th>tier</th><th class=num>match/eval</th><th class=num>emit</th><th class=num>cohort-out</th><th class=num>ttl</th></tr>'+(rows.join('')||'<tr><td colspan=9 class=mute>no patches</td></tr>');
  let b='';for(const i of s.boundaries.instances||[]){if(!i.ok)continue;const r=i.reply.report;
    b+=`<p><b>${esc(i.instance)}</b> ${r.monitoring?'<span class=ok>monitoring</span>':'<span class=mute>off — run <code>boundaries on</code></span>'}</p>`;
    if(r.edges.length)b+='<table><tr><th>from</th><th>to</th><th class=num>msgs</th></tr>'+r.edges.map(e=>`<tr><td>${esc(e.from_supervisor)} <span class=mute>${esc(e.from_actor_type)}</span></td><td>${esc(e.to_supervisor)} <span class=mute>${esc(e.to_actor_type)}</span></td><td class=num>${e.messages}</td></tr>`).join('')+'</table>';
    if(r.restarts.length)b+='<table><tr><th>supervisor</th><th>actor</th><th class=num>restarts</th><th class=num>recent</th><th class=num>escalations</th></tr>'+r.restarts.map(x=>`<tr><td>${esc(x.supervisor)}</td><td>${esc(x.actor_type)}</td><td class=num>${x.restarts}</td><td class=num>${x.recent}</td><td class=num>${x.escalations}</td></tr>`).join('')+'</table>';
    for(const f of r.findings)b+=`<p class=bad>${esc(f)}</p>`}
  document.getElementById('bound').innerHTML=b;
}
async function events(){
  const r=await api('/api/events?after='+last);const el=document.getElementById('events');
  const atEnd=el.scrollTop+el.clientHeight>=el.scrollHeight-4;
  for(const e of r.events){el.textContent+=`${e.instance}  ${e.text}\n`}
  last=r.last;if(el.textContent.length>200000)el.textContent=el.textContent.slice(-150000);
  if(atEnd)el.scrollTop=el.scrollHeight;
}
document.getElementById('f').onsubmit=async ev=>{ev.preventDefault();const c=document.getElementById('cmd').value;
  const r=await api('/api/cmd',{method:'POST',body:JSON.stringify({command:c})});
  const o=document.getElementById('out');o.className=r.error?'bad':'';o.textContent=r.error||((r.log||[]).join('\n')+(r.text||''));state()};
const tick=()=>Promise.all([state(),events()]).catch(e=>document.getElementById('summary').textContent='error: '+e);
tick();setInterval(tick,1500);"##;


#[cfg(test)]
mod ssr_tests {
    use super::*;

    #[test]
    fn ssr_page_renders_read_only_badge_and_keeps_console_ids() {
        let ro = render_page(true);
        assert!(ro.contains("connecting… · read-only"), "{ro}");
        for id in ["id=\"summary\"", "id=\"f\"", "id=\"cmd\"", "id=\"out\"", "id=\"inst\"", "id=\"patches\"", "id=\"bound\"", "id=\"events\""] {
            assert!(ro.contains(id), "{id} missing");
        }
        assert!(ro.contains("/api/state") && ro.contains("/api/events") && ro.contains("/api/cmd"));
        let rw = render_page(false);
        assert!(rw.contains("connecting…</span>"), "{rw}");
    }
}
