//! `atto-debug` (invoked as `atto debug` by the atto CLI).

mod client;
mod commands;
mod demo;
mod fleet;
#[path = "../../mcp/src/mod.rs"]
mod mcp;
mod ops;
mod render;
mod source;
#[path = "../../web/src/mod.rs"]
mod web;

use client::Client;
use commands::Cmd;
use fleet::{Fleet, Rollout};
use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

const USAGE: &str = "\
atto debug — attach to live Atto runtimes

usage:
  atto-debug attach TARGET... [OPTIONS] [-c COMMAND]...   one target, or many (fleet)
  atto-debug ps                                          debuggable Atto processes of this user
  atto-debug launch [OPTIONS] -- PROGRAM [ARGS...]        start PROGRAM with the agent dialing back
  atto-debug web    TARGET... [--port 7431] [--read-only] [OPTIONS]
  atto-debug mcp    TARGET... [--allow-mutation | --read-only] [OPTIONS]
  atto-debug dap    TARGET... [--tenant-vm ID] [--allow-raw-memory] [OPTIONS]
  atto-debug demo-target [--listen EP] [--instance NAME] [--workers N] [--rate HZ] [--duration SECS] [--storm-every N]
  atto-debug studio        print the Atto Studio descriptor (protocol 1.0)

TARGET: pid:N | tcp:HOST:PORT | HOST:PORT | unix:PATH   (the runtime listens when started with ATTO_DEBUG=...)
        Without a target, the one process that `ps` lists is used.
OPTIONS:
  --token T              session token (or ATTO_DEBUG_TOKEN)
  --targets-file FILE    one target per line (# comments)
  --stages 1,25,100      instance canary: cumulative % of instances per stage
  --hold SECS            health hold between stages (default 0)
  --max-dropped N        roll back if a patched instance drops more events during a hold (default 1000)
  --observe              watch beside another debugger; change nothing, but may resume held threads
  --source-root DIR      where to find source files that are not at their build path (repeatable)
  --via tcp|stdio        launch transport (default tcp, loopback reverse attach)

runtime side:  ATTO_DEBUG=auto (found by pid) | tcp:127.0.0.1:7420 | unix:/run/app/debug.sock | stdio | connect:tcp:H:P   (default off)
               ATTO_DEBUG_BREAK=1 lets a debugger hold threads at breakpoints   (default off)
";

struct Opts {
    targets: Vec<String>,
    token: Option<String>,
    commands: Vec<String>,
    plan: Rollout,
    port: u16,
    read_only: bool,
    observe: bool,
    source_roots: Vec<std::path::PathBuf>,
    allow_mutation: bool,
    via: String,
    program: Vec<String>,
    kv: HashMap<String, String>,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { targets: vec![], token: std::env::var("ATTO_DEBUG_TOKEN").ok().filter(|t| !t.is_empty()), commands: vec![],
        plan: Rollout::default(), port: 7431, read_only: false, allow_mutation: false, observe: false, source_roots: vec![], via: "tcp".into(), program: vec![], kv: HashMap::new() };
    let mut i = 0;
    let val = |i: &mut usize| -> Result<String, String> { *i += 1; args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", args[*i - 1])) };
    while i < args.len() {
        match args[i].as_str() {
            "--" => { o.program = args[i + 1..].to_vec(); break; }
            "--token" => o.token = Some(val(&mut i)?),
            "-c" | "--command" => o.commands.push(val(&mut i)?),
            "--targets-file" => {
                let f = val(&mut i)?;
                let text = std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?;
                o.targets.extend(text.lines().map(|l| l.split('#').next().unwrap().trim()).filter(|l| !l.is_empty()).map(String::from));
            }
            "--stages" => o.plan.stages = val(&mut i)?.split(',').map(|s| s.trim().trim_end_matches('%').parse::<u32>().map_err(|_| format!("bad stage `{s}`"))).collect::<Result<_, _>>()?,
            "--hold" => o.plan.hold = Duration::from_secs(val(&mut i)?.parse().map_err(|_| "bad --hold")?),
            "--max-dropped" => o.plan.max_dropped = val(&mut i)?.parse().map_err(|_| "bad --max-dropped")?,
            "--port" => o.port = val(&mut i)?.parse().map_err(|_| "bad --port")?,
            "--read-only" => o.read_only = true,
            "--allow-mutation" => o.allow_mutation = true,
            "--observe" => o.observe = true,
            "--source-root" => o.source_roots.push(val(&mut i)?.into()),
            "--via" => o.via = val(&mut i)?,
            s if s.starts_with("--") => { let k = s[2..].to_string(); let v = val(&mut i)?; o.kv.insert(k, v); }
            s => o.targets.push(s.to_string()),
        }
        i += 1;
    }
    Ok(o)
}

#[cfg(unix)]
fn processes() -> Result<Vec<u32>, String> { atto_debug_agent::discovery::running().map_err(|e| e.to_string()) }
#[cfg(not(unix))]
fn processes() -> Result<Vec<u32>, String> { Ok(Vec::new()) }

fn only_process() -> Result<String, String> {
    match processes()?.as_slice() {
        [pid] => Ok(format!("pid:{pid}")),
        [] => Err("no target given, and no Atto process is listening (start one with ATTO_DEBUG=auto)".into()),
        many => Err(format!("name a target: {}", many.iter().map(|p| format!("pid:{p}")).collect::<Vec<_>>().join(", "))),
    }
}

fn list_processes(token: Option<&str>) -> Result<(), String> {
    let pids = processes()?;
    if pids.is_empty() { println!("no Atto process is listening (start one with ATTO_DEBUG=auto)"); return Ok(()); }
    println!("{:<12} {:<24} {:<11} {:>5} {:>7}  CLIENTS", "TARGET", "INSTANCE", "BREAKPOINTS", "HELD", "PATCHES");
    for pid in pids {
        let target = format!("pid:{pid}");
        let info = Client::observe(&target, token).and_then(|mut c| { let me = c.build.clone(); c.ok(atto_debug_proto::Request::Info).map(|r| (me, r)) });
        match info {
            Ok((build, atto_debug_proto::Reply::Info { breakpoints_allowed, held_threads, patches, clients, .. })) => {
                let others: Vec<String> = clients.iter().filter(|c| c.controls).map(|c| c.client.clone()).collect();
                println!("{target:<12} {:<24} {:<11} {held_threads:>5} {patches:>7}  {}", build.instance, if breakpoints_allowed { "allowed" } else { "off" }, if others.is_empty() { "-".into() } else { others.join(", ") });
            }
            Ok(_) => println!("{target:<12} unexpected reply"),
            Err(e) => println!("{target:<12} {e}"),
        }
    }
    Ok(())
}

fn connect_fleet(o: &Opts) -> Result<Fleet, String> {
    let found = if o.targets.is_empty() { vec![only_process()?] } else { o.targets.clone() };
    let f = if o.observe { Fleet::observe(&found, o.token.as_deref()) } else { Fleet::connect(&found, o.token.as_deref()) };
    let ok = f.members.iter().filter(|m| m.client.is_ok()).count();
    for m in &f.members {
        match &m.client {
            Ok(c) => eprintln!("attached {} ({}, {}, session {})", m.instance(), c.target, c.build.profile, c.session),
            Err(e) => eprintln!("could not attach {}: {e}", m.target),
        }
    }
    if ok == 0 { return Err("no instance attached".into()); }
    if f.mixed_builds() { eprintln!("note: instances run different builds; ordinal (#N) selectors are refused, use id:/fn:/kind:"); }
    Ok(f)
}

fn run_line(fleet: &mut Fleet, line: &str, plan: &Rollout, out: &mut impl Write) -> bool {
    match commands::parse(line) {
        Ok(Cmd::Quit) => return false,
        Ok(Cmd::Help) => { let _ = write!(out, "{}", commands::HELP); }
        Ok(Cmd::Follow(d)) => follow(fleet, d, out),
        Ok(Cmd::Sleep(d)) => std::thread::sleep(d),
        Ok(Cmd::Held { instance, req }) => { let _ = write!(out, "{}", ops::held_text(fleet, instance.as_deref(), req)); }
        Ok(Cmd::Resolve(file, line)) => {
            let _ = writeln!(out, "{}", ops::resolve(fleet, &file, line));
        }
        Ok(Cmd::Req(req)) => {
            let detach = matches!(req, atto_debug_proto::Request::Detach);
            let _ = write!(out, "{}", ops::exec_text(fleet, req, plan));
            if detach { return false; }
        }
        Err(e) => { let _ = writeln!(out, "error: {e}"); }
    }
    let _ = out.flush();
    true
}

fn follow(fleet: &mut Fleet, d: Duration, out: &mut impl Write) {
    let multi = fleet.members.len() > 1;
    let mut cursors = HashMap::new();
    let end = Instant::now() + d;
    let mut last_ping = Instant::now();
    while Instant::now() < end {
        for (inst, e) in fleet.poll(&mut cursors, 1000) {
            let line = render::event(&e);
            let _ = if multi { writeln!(out, "{inst}  {line}") } else { writeln!(out, "{line}") };
        }
        let _ = out.flush();
        if last_ping.elapsed() > Duration::from_secs(30) { fleet.broadcast(&atto_debug_proto::Request::Ping); last_ping = Instant::now(); }
    }
}

fn repl(fleet: &mut Fleet, o: &Opts) {
    let mut out = std::io::stdout();
    if !o.commands.is_empty() {
        for c in &o.commands { if !run_line(fleet, c, &o.plan, &mut out) { return; } }
        return;
    }
    // Keep the lease alive while the operator thinks.
    let _ = write!(out, "{}type `help` for commands\n> ", if fleet.members.len() > 1 { format!("fleet of {}; ", fleet.members.len()) } else { String::new() });
    let _ = out.flush();
    let plan = o.plan.clone();
    fleet.lines_with_heartbeat(std::io::BufReader::new(std::io::stdin()), move |f, line| {
        let mut out = std::io::stdout();
        if !run_line(f, &line, &plan, &mut out) { return false; }
        let _ = write!(out, "> ");
        let _ = out.flush();
        true
    });
    let _ = fleet.broadcast(&atto_debug_proto::Request::Detach);
}

fn launch(o: &Opts) -> Result<(), String> {
    let (prog, args) = o.program.split_first().ok_or("launch needs `-- PROGRAM [ARGS]`")?;
    let token = match &o.token {
        Some(t) if !t.is_empty() => t.clone(),
        Some(_) => return Err("empty debug token".into()),
        None => web::random_token().map_err(|e| format!("secure entropy unavailable: {e}"))?,
    };
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args).env("ATTO_DEBUG_TOKEN", &token);
    let (client, mut child) = match o.via.as_str() {
        "stdio" => {
            cmd.env("ATTO_DEBUG", "stdio").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
            let mut child = cmd.spawn().map_err(|e| format!("{prog}: {e}"))?;
            let (r, w) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
            (Client::from_parts(format!("stdio:{prog}"), Box::new(r), Box::new(w), Some(&token))?, child)
        }
        "tcp" => {
            let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            let addr = l.local_addr().map_err(|e| e.to_string())?;
            cmd.env("ATTO_DEBUG", format!("connect:tcp:{addr}"));
            let child = cmd.spawn().map_err(|e| format!("{prog}: {e}"))?;
            l.set_nonblocking(true).map_err(|e| e.to_string())?;
            let deadline = Instant::now() + Duration::from_secs(15);
            let s = loop {
                match l.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                    Err(e) => return Err(format!("{prog} did not attach (is it built with the debug agent and reading ATTO_DEBUG?): {e}")),
                }
            };
            s.set_nonblocking(false).map_err(|e| e.to_string())?;
            let r = s.try_clone().map_err(|e| e.to_string())?;
            (Client::from_parts(format!("launch:{prog}"), Box::new(r), Box::new(s), Some(&token))?, child)
        }
        v => return Err(format!("unknown --via `{v}`")),
    };
    eprintln!("attached {} (pid {}, {})", client.build.instance, client.build.pid, client.build.profile);
    let mut fleet = Fleet::from_clients(vec![client]);
    repl(&mut fleet, o);
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}

struct FleetDapBackend(Fleet);

impl atto_debug_dap::DapBackend for FleetDapBackend {
    fn send(&mut self, req: atto_debug_proto::Request) -> Result<atto_debug_proto::Reply, String> {
        self.0
            .broadcast(&req)
            .into_iter()
            .next()
            .map(|(_, r)| r)
            .unwrap_or_else(|| Err("no connected instance".into()))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((sub, rest)) = args.split_first() else { print!("{USAGE}"); return };
    let result = (|| -> Result<(), String> {
        let mut o = parse_opts(rest)?;
        if o.read_only && !matches!(sub.as_str(), "web" | "mcp") {
            return Err("--read-only is for `web` and `mcp`".into());
        }
        if o.read_only { o.allow_mutation = false; }
        match sub.as_str() {
            "-h" | "--help" | "help" => { print!("{USAGE}"); Ok(()) }
            "studio" if rest.is_empty() => {
                // Native tool descriptor for Atto Studio (protocol 1.0).
                // Permissions are requests, never grants.
                println!(r#"{{"id":"atto.debugger","version":"0.1.0","protocol_version":"1.0","kind":"native_tool","capabilities":["live_attach","web_console","mcp","dap","semantic_inspection"],"commands":[{{"id":"debugger.web","title":"Open debugger web console"}},{{"id":"debugger.mcp","title":"Debugger MCP server"}},{{"id":"debugger.dap","title":"Debugger DAP server"}}],"permissions":[{{"kind":"net","host":"127.0.0.1"}},{{"kind":"ui_notify"}}],"limits":{{"max_payload_bytes":65536,"max_headers":64}}}}"#);
                Ok(())
            }
            "-V" | "--version" => { println!("atto-debug {}", env!("CARGO_PKG_VERSION")); Ok(()) }
            "ps" => list_processes(o.token.as_deref()),
            "attach" => { let mut f = connect_fleet(&o)?; repl(&mut f, &o); Ok(()) }
            "launch" => launch(&o),
            "web" => {
                let f = connect_fleet(&o)?;
                let config = web::Config { port: o.port, read_only: o.read_only, observe: o.observe, source_roots: o.source_roots.clone(), plan: o.plan.clone() };
                web::serve(f, config, |url| { println!("atto debug console: {url}"); let _ = std::io::stdout().flush(); })
            }
            "mcp" => {
                let f = connect_fleet(&o)?;
                mcp::Server::new(f, o.allow_mutation).with_source_roots(o.source_roots.clone()).serve(std::io::BufReader::new(std::io::stdin()), std::io::stdout());
                Ok(())
            }
            "dap" => {
                let f = connect_fleet(&o)?;
                let auth = atto_debug_proto::DebugAuthContext {
                    principal: o.kv.get("principal").cloned().unwrap_or_else(|| "dap-client".into()),
                    allowed_tenant_vm: o.kv.get("tenant-vm").cloned(),
                    allow_raw_memory: o.kv.get("allow-raw-memory").is_some_and(|v| v == "true" || v == "1"),
                    allow_mutation: false,
                };
                let mut dap = atto_debug_dap::DapServer::new(FleetDapBackend(f), auth);
                dap.serve(std::io::BufReader::new(std::io::stdin()), std::io::stdout()).map_err(|e| e.to_string())
            }
            "demo-target" => demo::run(demo::DemoOpts {
                listen: o.kv.get("listen").cloned(),
                instance: o.kv.get("instance").cloned().unwrap_or_else(|| "demo-1".into()),
                workers: o.kv.get("workers").and_then(|v| v.parse().ok()).unwrap_or(4),
                rate: o.kv.get("rate").and_then(|v| v.parse().ok()).unwrap_or(200),
                duration: o.kv.get("duration").and_then(|v| v.parse().ok()).filter(|d| *d > 0).map(Duration::from_secs),
                token: o.token.clone(),
                storm_every: o.kv.get("storm-every").and_then(|v| v.parse().ok()).unwrap_or(0),
            }),
            other => Err(format!("unknown command `{other}`\n\n{USAGE}")),
        }
    })();
    if let Err(e) = result { eprintln!("atto-debug: {e}"); std::process::exit(1); }
}
