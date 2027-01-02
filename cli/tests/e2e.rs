//! End-to-end: the real `atto-debug` binary against live demo-target processes.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_atto-debug");

struct Demo { child: Child, endpoint: String }
impl Drop for Demo { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }

fn demo(instance: &str, extra: &[&str]) -> Demo {
    let mut child = Command::new(BIN).args(["demo-target", "--listen", "tcp:127.0.0.1:0", "--instance", instance, "--duration", "60"]).args(extra)
        .env_remove("ATTO_DEBUG").env_remove("ATTO_DEBUG_TOKEN")
        .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let endpoint = line.trim().strip_prefix("ATTO_DEBUG_LISTENING ").expect("demo did not report endpoint").to_string();
    Demo { child, endpoint }
}

fn run(args: &[&str]) -> String {
    let out = Command::new(BIN).args(args).env_remove("ATTO_DEBUG_TOKEN").output().unwrap();
    String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
}

#[test]
fn attach_trace_log_jit_boundaries_detach() {
    let d = demo("e2e-1", &["--storm-every", "100"]);
    let out = run(&["attach", &d.endpoint,
        "-c", r#"trace fn:Worker.query_db where "attempt >= 2 && ctx.tenant == \"acme\"" ttl 30"#,
        "-c", r#"log kind:supervisor.restart "restart {actor_type}: {reason}" level warn"#,
        "-c", "boundaries on",
        "-c", "jit on threshold 0",
        "-c", "sleep 2.5",
        "-c", "events 500", "-c", "patches", "-c", "boundaries", "-c", "detach"]);
    assert!(out.contains("jit on threshold 0"), "{out}");
    let traces: Vec<&str> = out.lines().filter(|l| l.contains("actor.send Worker.query_db")).collect();
    assert!(!traces.is_empty(), "no trace events:\n{out}");
    for l in &traces { assert!(l.contains("tenant=acme") && !l.contains("attempt=1 "), "predicate violated: {l}"); }
    assert!(out.contains("warn") && out.contains("restart DbConn:"), "{out}");
    assert!(out.contains("Compiled"), "trace patch should be on the compiled tier:\n{out}");
    assert!(out.contains("/root/http/pool (Worker) -> /root/db (DbConn)"), "{out}");
    assert!(out.contains("restart storm"), "{out}");
    assert!(out.contains("detached; reverted"), "{out}");
    // Reattach: the process kept running and nothing is armed any more.
    let again = run(&["attach", &d.endpoint, "-c", "info"]);
    assert!(again.contains("0 armed;  patches 0"), "{again}");
}

#[test]
fn fleet_canary_stages_and_user_cohort() {
    let ds: Vec<Demo> = (0..3).map(|i| demo(&format!("fleet-{i}"), &[])).collect();
    let mut args = vec!["attach"];
    args.extend(ds.iter().map(|d| d.endpoint.as_str()));
    args.extend(["--stages", "34,100", "--hold", "1",
        "-c", "trace fn:Acceptor.accept cohort users:u7,u42 ttl 30 id vip",
        "-c", "sleep 2", "-c", "events 1000", "-c", "detach"]);
    let out = run(&args);
    assert!(out.contains("stage 1 (34%): 1 instance(s) patched") && out.contains("stage 2 (100%): 3 instance(s) patched"), "{out}");
    let evs: Vec<&str> = out.lines().filter(|l| l.contains("Acceptor.accept")).collect();
    assert!(!evs.is_empty(), "{out}");
    for l in evs { assert!(l.contains("user=u7)") || l.contains("user=u42)") || l.contains("user=u7 ") || l.contains("user=u42 "), "outside cohort: {l}"); }
    for i in 0..3 { assert!(out.contains(&format!("== fleet-{i}")), "{out}"); }
}

#[test]
fn launch_over_stdio_and_tcp() {
    for via in ["tcp", "stdio"] {
        let out = run(&["launch", "--via", via, "-c", "info", "-c", "tree", "--", BIN, "demo-target", "--instance", &format!("launched-{via}"), "--duration", "5"]);
        assert!(out.contains(&format!("instance  launched-{via}")), "{via}: {out}");
        assert!(out.contains("/root/db") && out.contains("DbConn #200"), "{via}: {out}");
    }
}

#[test]
fn token_and_exclusive_session() {
    let mut child = Command::new(BIN).args(["demo-target", "--listen", "tcp:127.0.0.1:0", "--instance", "authd", "--duration", "30"])
        .env("ATTO_DEBUG_TOKEN", "t0ken").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let d = Demo { endpoint: line.trim().split(' ').nth(1).unwrap().into(), child };
    assert!(run(&["attach", &d.endpoint, "-c", "info"]).contains("authentication failed"));
    assert!(run(&["attach", &d.endpoint, "--token", "nope", "-c", "info"]).contains("authentication failed"));
    let mut holder = Command::new(BIN).args(["attach", &d.endpoint, "--token", "t0ken", "-c", "sleep 3"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert!(run(&["attach", &d.endpoint, "--token", "t0ken", "-c", "info"]).contains("another debugger session"));
    holder.wait().unwrap();
    assert!(run(&["attach", &d.endpoint, "--token", "t0ken", "-c", "info"]).contains("instance  authd"));
}

fn mcp(endpoint: &str, allow: bool) -> (Child, impl FnMut(Value) -> Value) {
    let mut args = vec!["mcp", endpoint];
    if allow { args.push("--allow-mutation"); }
    let mut child = Command::new(BIN).args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let call = move |msg: Value| {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        if msg.get("id").is_none() {
            return Value::Null;
        }
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    (child, call)
}

fn initialize_mcp(call: &mut impl FnMut(Value) -> Value) {
    let init = call(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}
    }}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    let early = call(json!({"jsonrpc":"2.0","id":100,"method":"tools/list"}));
    assert_eq!(early["error"]["code"], -32002);
    call(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
}

#[test]
fn mcp_tools_respect_mutation_flag() {
    let d = demo("mcp-e2e", &[]);
    {
        let (mut child, mut call) = mcp(&d.endpoint, false);
        initialize_mcp(&mut call);
        let tools = call(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"debug_sites") && !names.contains(&"debug_trace"), "{names:?}");
        let r = call(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "debug_trace", "arguments": {"sites": ["#0"]}}}));
        assert_eq!(r["result"]["isError"], true);
        let _ = child.kill();
        let _ = child.wait();
    }
    std::thread::sleep(Duration::from_millis(300)); // session released on disconnect
    let (mut child, mut call) = mcp(&d.endpoint, true);
    initialize_mcp(&mut call);
    let r = call(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "debug_log", "arguments": {
        "sites": ["fn:Worker.respond"], "template": "{status} for {ctx.user}", "where": "status == 200", "ttl_secs": 30}}}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    std::thread::sleep(Duration::from_millis(1000));
    let ev = call(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "debug_events", "arguments": {}}}));
    let events = ev["result"]["structuredContent"]["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert!(events.iter().all(|e| e["event"]["message"].as_str().unwrap().starts_with("200 for u")));
    let bad = call(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "debug_trace", "arguments": {"sites": ["#0"], "where": "password == \"x\""}}}));
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    let _ = child.kill();
    let _ = child.wait();
}
