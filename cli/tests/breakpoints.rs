//! Breakpoints through the real `atto-debug` binary: command line, MCP and web.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_atto-debug");

struct Running { child: Child, line: String }
impl Drop for Running { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }

fn start(args: &[&str], breakpoints: bool) -> Running {
    let mut c = Command::new(BIN);
    c.args(args).env_remove("ATTO_DEBUG").env_remove("ATTO_DEBUG_TOKEN").env_remove("ATTO_DEBUG_BREAK").stdout(Stdio::piped()).stderr(Stdio::null());
    if breakpoints { c.env("ATTO_DEBUG_BREAK", "1"); }
    let mut child = c.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    Running { child, line: line.trim().into() }
}

fn demo(name: &str, breakpoints: bool) -> (Running, String) {
    let d = start(&["demo-target", "--listen", "tcp:127.0.0.1:0", "--instance", name, "--duration", "60"], breakpoints);
    let endpoint = d.line.strip_prefix("ATTO_DEBUG_LISTENING ").expect("demo endpoint").to_string();
    (d, endpoint)
}

fn attach(endpoint: &str, commands: &[&str]) -> String {
    let mut args = vec!["attach", endpoint];
    for c in commands { args.extend(["-c", c]); }
    let out = Command::new(BIN).args(&args).env_remove("ATTO_DEBUG_TOKEN").output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Mcp { child: Child, stdin: ChildStdin, stdout: BufReader<ChildStdout>, id: u64 }
impl Drop for Mcp { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }

impl Mcp {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(BIN).arg("mcp").args(args).env_remove("ATTO_DEBUG_TOKEN")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut m = Self { child, stdin, stdout, id: 0 };
        m.ask("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test-agent", "version": "1"}}));
        writeln!(m.stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        m
    }
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].take()
    }
    fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let mut r = self.ask("tools/call", json!({"name": name, "arguments": arguments}));
        if r["isError"] == true { Err(r["content"][0]["text"].as_str().unwrap().into()) } else { Ok(r["structuredContent"].take()) }
    }
    fn tools(&mut self) -> Vec<String> {
        self.ask("tools/list", json!({}))["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().into()).collect()
    }
}

#[test]
fn command_line_sets_reads_and_resumes_a_breakpoint() {
    let (_d, endpoint) = demo("cli-break", true);
    let out = attach(&endpoint, &["break fn:Worker.respond where status == 200 hold 20", "sleep 1", "stops",
        "eval 1 status", "eval 1 nope", "step 1", "resume 1", "rm all", "stops", "info"]);
    assert!(out.contains("applied patch"), "{out}");
    assert!(out.contains("stop 1  Worker.respond") && out.contains("    status = 200"), "{out}");
    assert!(out.contains("\n200\n"), "eval: {out}");
    assert!(out.contains("`nope` is not a field"), "{out}");
    assert!(out.contains("reports no call stack, so it cannot step"), "{out}");
    assert!(out.contains("resumed 1"), "{out}");
    assert!(out.contains("no thread is held"), "{out}");
    assert!(out.contains("breaks    allowed, 0 thread(s) held") && out.contains("atto-debug/0.1.0 (controls)"), "{out}");
}

#[test]
fn a_process_started_without_permission_refuses() {
    let (_d, endpoint) = demo("no-break", false);
    let out = attach(&endpoint, &["break fn:Worker.respond", "info", "count fn:Worker.respond"]);
    assert!(out.contains("ATTO_DEBUG_BREAK=1") && out.contains("ROLLED BACK") && out.contains("breaks    off"), "{out}");
    assert!(out.contains("applied patch"), "counting still works: {out}");
}

#[test]
fn an_agent_holds_a_thread_while_an_observer_watches() {
    let (_d, endpoint) = demo("mcp-break", true);
    let mut agent = Mcp::start(&[&endpoint, "--allow-mutation"]);
    let set = agent.call("debug_break", json!({"sites": ["fn:Worker.respond"], "wait_ms": 10_000, "hold_secs": 60})).unwrap();
    let stop = &set["stops"][0]["reply"]["stops"][0];
    let id = stop["id"].as_u64().unwrap_or_else(|| panic!("{set}"));
    assert_eq!((&stop["symbol"], &stop["patch"]), (&json!("Worker.respond"), &set["patch_id"]));

    // A second agent attaches beside the first. It reads, and may only resume.
    let mut watcher = Mcp::start(&[&endpoint, "--allow-mutation", "--observe"]);
    let info = watcher.call("debug_info", json!({})).unwrap();
    let clients = info["instances"][0]["reply"]["clients"].as_array().unwrap();
    assert!(clients.iter().any(|c| c["client"] == "test-agent (MCP)" && c["controls"] == true), "{info}");
    assert!(watcher.call("debug_break", json!({"sites": ["fn:Worker.respond"]})).unwrap_err().contains("only observes"));
    assert_eq!(watcher.call("debug_stops", json!({})).unwrap()["instances"][0]["reply"]["stops"][0]["id"], id);

    let eval = agent.call("debug_eval", json!({"stop_id": id, "expressions": ["status >= 200", "nope"]})).unwrap();
    assert_eq!(eval["results"][0]["value"], true);
    assert!(eval["results"][1]["error"].as_str().unwrap().contains("nope"));
    agent.call("debug_remove", json!({})).unwrap();
    assert!(agent.call("debug_eval", json!({"stop_id": id, "expressions": ["status"]})).unwrap_err().contains("no held thread"));
    assert!(agent.call("debug_eval", json!({"stop_id": id, "expressions": []})).is_err());
    assert!(agent.call("debug_source", json!({"file": "/etc/passwd"})).unwrap_err().contains("no file matching"));
}

#[test]
fn control_tools_need_permission() {
    let (_d, endpoint) = demo("mcp-read", true);
    let mut m = Mcp::start(&[&endpoint]);
    let tools = m.tools();
    for name in ["debug_stops", "debug_eval", "debug_source"] { assert!(tools.iter().any(|t| t == name), "{name}"); }
    for name in ["debug_break", "debug_step", "debug_resume"] {
        assert!(!tools.iter().any(|t| t == name), "{name}");
        assert!(m.call(name, json!({"sites": ["#0"], "stop_id": 1})).unwrap_err().contains("--allow-mutation"), "{name}");
    }
    // --read-only wins over --allow-mutation.
    let mut careful = Mcp::start(&[&endpoint, "--observe", "--allow-mutation", "--read-only"]);
    assert!(!careful.tools().contains(&"debug_break".to_string()));
}

fn http(web: &Running, method: &str, path: &str, body: &str) -> Value {
    let rest = web.line.split("http://").nth(1).unwrap();
    let (host, token) = rest.split_once("/#token=").unwrap();
    let mut s = std::net::TcpStream::connect(host).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Atto-Debug-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    serde_json::from_str(text.split_once("\r\n\r\n").unwrap().1).unwrap_or_else(|e| panic!("{e}: {text}"))
}
fn web_command(web: &Running, command: &str) -> String {
    let r = http(web, "POST", "/api/cmd", &json!({"command": command}).to_string());
    r["text"].as_str().or(r["error"].as_str()).unwrap().to_string()
}

#[test]
fn web_console_modes() {
    let (_d, endpoint) = demo("web-break", true);
    let mut agent = Mcp::start(&[&endpoint, "--allow-mutation"]);
    let set = agent.call("debug_break", json!({"sites": ["fn:Worker.respond"], "wait_ms": 10_000, "hold_secs": 60})).unwrap();
    let id = set["stops"][0]["reply"]["stops"][0]["id"].as_u64().unwrap();
    let patch = set["patch_id"].as_str().unwrap();

    let locked = start(&["web", &endpoint, "--port", "0", "--observe", "--read-only"], false);
    assert!(web_command(&locked, &format!("resume {id}")).contains("read-only"));
    assert!(web_command(&locked, "resume").contains("read-only"));

    let web = start(&["web", &endpoint, "--port", "0", "--observe"], false);
    let state = http(&web, "GET", "/api/state", "");
    assert_eq!((&state["mode"], &state["stops"]["instances"][0]["reply"]["stops"][0]["id"]), (&json!("observe"), &json!(id)));
    assert_eq!(state["lines"]["web-break"][patch].as_array().unwrap().len(), 1, "{state}");
    assert!(web_command(&web, &format!("step {id}")).contains("only observes"));
    assert_eq!(web_command(&web, &format!("resume web-break/{id}")), format!("resumed {id}\n"));
    assert!(web_command(&web, "resume other/1").contains("no attached instance is named `other`"));
    let source = http(&web, "GET", "/api/source?instance=web-break&file=%2Fetc%2Fpasswd", "");
    assert!(source["source"].is_null(), "{source}");
}

#[test]
fn a_looked_up_line_is_the_line_that_break_uses() {
    let (_d, endpoint) = demo("resolve", true);
    let mut agent = Mcp::start(&[&endpoint]);
    let sites = agent.call("debug_sites", json!({"selector": "fn:Worker.respond"})).unwrap();
    let site = &sites["instances"][0]["reply"]["sites"][0];
    let (path, line) = (site["file"].as_str().unwrap(), &site["line"]);
    // Both the whole path and the file name alone find it.
    for file in [path, path.rsplit('/').next().unwrap()] {
        let found = agent.call("debug_resolve_breakpoint", json!({"file": file, "line": line})).unwrap();
        let instance = &found["instances"][0];
        assert_eq!((&instance["status"], &instance["sites"][0]["ordinal"]), (&json!("exact"), &site["ordinal"]), "{found}");
    }
    let none = agent.call("debug_resolve_breakpoint", json!({"file": path, "line": 99_999})).unwrap();
    assert_eq!(none["instances"][0]["status"], "unavailable");
}

#[test]
fn a_wait_ends_when_any_instance_stops() {
    let (_a, one) = demo("wait-busy", true);
    // This one has no workers, so nothing ever stops there.
    let idle = start(&["demo-target", "--listen", "tcp:127.0.0.1:0", "--instance", "wait-idle", "--duration", "60", "--workers", "0"], true);
    let two = idle.line.strip_prefix("ATTO_DEBUG_LISTENING ").unwrap().to_string();
    let mut m = Mcp::start(&[&one, &two, "--allow-mutation"]);
    let begun = std::time::Instant::now();
    let set = m.call("debug_break", json!({"sites": ["fn:Worker.respond"], "wait_ms": 20_000, "hold_secs": 60})).unwrap();
    assert!(begun.elapsed() < Duration::from_secs(15), "{:?}", begun.elapsed());
    assert!(set["stops"].as_array().unwrap().iter().any(|i| !i["reply"]["stops"].as_array().unwrap().is_empty()), "{set}");
}

#[test]
fn the_last_line_of_piped_input_needs_no_newline() {
    let (_d, endpoint) = demo("piped", false);
    let mut child = Command::new(BIN).args(["attach", &endpoint]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"info").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("breaks    off"), "{out:?}");
}
