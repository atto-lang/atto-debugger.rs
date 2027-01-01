//! `atto-debug web`: local web console for one or many attached instances.
//!
//! Binds loopback only. Every API call must carry the per-launch token (the
//! printed URL carries it in the fragment, which browsers never send to other
//! sites) and a loopback `Host` header, blocking CSRF and DNS rebinding.

use crate::commands::{self, Cmd};
use maud::{html, Markup, PreEscaped};
use crate::fleet::{Fleet, Rollout};
use crate::{ops, source};
use atto_debug_proto::{Reply, Request};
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
    config: Config,
}

pub struct Config {
    pub port: u16,
    pub read_only: bool,
    /// Attached as an observer: another debugger controls the processes.
    pub observe: bool,
    pub source_roots: Vec<std::path::PathBuf>,
    pub plan: Rollout,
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

pub fn serve(mut fleet: Fleet, config: Config, on_ready: impl FnOnce(String)) -> Result<(), String> {
    let port = config.port;
    fleet.broadcast(&Request::Identify { client: "web console".into() });
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let state = Arc::new(State { fleet: Mutex::new(fleet), events: Mutex::new((0, VecDeque::new())), token: random_token().map_err(|e| format!("secure entropy unavailable: {e}"))?, config });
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
        return respond(&stream, "200 OK", "text/html; charset=utf-8", render_page(st.config.read_only).as_bytes());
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
            let info = ops::exec_json(&mut f, Request::Info, &st.config.plan, &mut sink);
            let patches = ops::exec_json(&mut f, Request::Patches, &st.config.plan, &mut sink);
            let boundaries = ops::exec_json(&mut f, Request::Boundaries, &st.config.plan, &mut sink);
            let stops = ops::exec_json(&mut f, Request::Stops { after_id: 0, wait_ms: 0 }, &st.config.plan, &mut sink);
            let lines = patch_lines(&mut f);
            let mode = if st.config.read_only { "read_only" } else if st.config.observe { "observe" } else { "control" };
            json_ok(json!({"info": info, "patches": patches, "boundaries": boundaries, "stops": stops, "lines": lines, "mode": mode, "read_only": st.config.read_only}))
        }
        ("GET", "/api/events") => {
            let after: u64 = path.split_once("after=").and_then(|(_, v)| v.split('&').next()?.parse().ok()).unwrap_or(0);
            let g = st.events.lock().unwrap();
            let evs: Vec<&Value> = g.1.iter().filter(|e| e["n"].as_u64().unwrap_or(0) > after).collect();
            json_ok(json!({"events": evs, "last": g.0}))
        }
        ("GET", "/api/source") => {
            let (instance, file) = (query(&path, "instance"), query(&path, "file"));
            let mut f = st.fleet.lock().unwrap();
            json_ok(source::open(&mut f, instance.as_deref(), file.as_deref(), &st.config.source_roots))
        }
        ("POST", "/api/cmd") => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            let cmd = v["command"].as_str().unwrap_or("");
            let parsed = commands::parse(cmd);
            let out = match parsed {
                Ok(Cmd::Resolve(file, line)) => {
                    let mut f = st.fleet.lock().unwrap();
                    json!({"text": ops::resolve(&mut f, &file, line).to_string()})
                }
                Ok(Cmd::Req(req)) => {
                    if st.config.read_only && ops::is_mutation(&req) {
                        json!({"error": READ_ONLY})
                    } else {
                        let mut f = st.fleet.lock().unwrap();
                        json!({"text": ops::exec_text(&mut f, req, &st.config.plan)})
                    }
                }
                Ok(Cmd::Held { instance, req }) => {
                    if st.config.read_only && ops::is_mutation(&req) {
                        json!({"error": READ_ONLY})
                    } else {
                        json!({"text": ops::held_text(&mut st.fleet.lock().unwrap(), instance.as_deref(), req)})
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

const READ_ONLY: &str = "console is read-only (restart without --read-only to change running processes)";

/// The source lines behind each patch, by instance and patch id.
fn patch_lines(fleet: &mut Fleet) -> Value {
    let mut out = json!({});
    for (name, reply) in fleet.broadcast(&Request::Patches) {
        let Ok(Reply::Patches { patches }) = reply else { continue };
        if patches.is_empty() { continue; }
        let Ok((sites, _, _)) = source::sites(fleet, Some(&name)) else { continue };
        for p in patches {
            let lines: Vec<Value> = sites.iter().filter(|s| p.sites.contains(&s.ordinal)).map(|s| json!({"file": s.file, "line": s.line})).collect();
            out[&name][&p.id] = json!(lines);
        }
    }
    out
}

/// One percent-decoded query parameter.
fn query(path: &str, name: &str) -> Option<String> {
    let value = path.split_once('?')?.1.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='))?;
    let (mut out, mut bytes) = (Vec::new(), value.bytes());
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => {
                let hex = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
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
                    span id="clients" {}
                }
                main {
                    section {
                        h2 { "Source" }
                        div class="row" {
                            label { "Instance " select id="at" disabled {} }
                            label { "File " select id="file" disabled {} }
                            span id="match" class="mute" {}
                        }
                        div class="row" {
                            label class="grow" { "Only when " input id="where" autocomplete="off" placeholder="subtotal > 5000" {} }
                            label { "Hold (s) " input id="hold" type="number" min="1" max="300" value="30" {} }
                        }
                        div id="source" tabindex="0" role="region" aria-label="Source code" {}
                    }
                    section { h2 { "Held threads" } div id="stops" aria-live="polite" {} }
                    section class="wide" { h2 { "Breakpoints and probes" } table id="patches" {} }
                    section class="wide" {
                        h2 { "Command" }
                        form id="f" {
                            input id="cmd" autocomplete="off" placeholder="trace fn:Worker.* where \"attempt >= 2\" cohort pct:5 ttl 120   ·   help" {}
                            button { "Run" }
                        }
                        pre id="out" class="mute" { "Commands run on every attached instance. Patches roll out with the configured stages and roll back on failure." }
                    }
                    section { h2 { "Instances" } table id="inst" {} }
                    section { h2 { "Supervisor boundaries" } div id="bound" {} }
                    section { h2 { "Events" } pre id="events" {} }
                }
                script { (PreEscaped(JS)) }
            }
        }
    };
    markup.into_string()
}

const CSS: &str = include_str!("console.css");
const JS: &str = include_str!("console.js");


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
