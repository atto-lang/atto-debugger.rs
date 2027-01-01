//! `atto-debug mcp`: Model Context Protocol server over stdio (newline-delimited
//! JSON-RPC 2.0). Read-only tools are always available; tools that change a
//! running process (patches, JIT switch) exist only with `--allow-mutation`,
//! and even then can only apply verified, bounded, expiring probe patches.

mod breakpoints;
mod strict_json;

use crate::commands;
use crate::fleet::{Fleet, Rollout};
use crate::ops;
use atto_debug_proto::{Action, Cohort, DebugAuthContext, OnDetach, PatchSpec, Request, SiteSelector};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::time::Duration;

#[derive(PartialEq, Eq)]
enum Phase {
    New,
    Negotiated,
    Ready,
}

pub struct Server {
    phase: Phase,
    tenant_scope: Option<std::ffi::OsString>,
    fleet: Fleet,
    allow_mutation: bool,
    source_roots: Vec<std::path::PathBuf>,
    cursors: HashMap<String, u64>,
}

fn mutating(name: &str) -> bool {
    matches!(name, "debug_trace" | "debug_log" | "debug_boundaries_on" | "debug_remove" | "debug_jit") || breakpoints::mutates(name)
}

fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": desc, "annotations":{"readOnlyHint":!mutating(name)}, "inputSchema": {"additionalProperties":false,"type": "object", "properties": props, "required": required}})
}

impl Server {
    pub fn new(fleet: Fleet, allow_mutation: bool) -> Self { Self { phase: Phase::New, tenant_scope: std::env::var_os("ATTO_DEBUG_MCP_TENANT_VM"), fleet, allow_mutation, source_roots: Vec::new(), cursors: HashMap::new() } }

    pub fn with_source_roots(mut self, roots: Vec<std::path::PathBuf>) -> Self { self.source_roots = roots; self }

    fn tools(&self) -> Vec<Value> {
        let mut t = vec![
            tool("debug_info", "Build identity, profile, JIT state, armed sites and dropped-event counts for every attached instance.", json!({}), &[]),
            tool("debug_sites", "List compiler-emitted probe sites and their readable fields. Selector: FILE:LINE, #N, id:SEMANTIC, fn:GLOB, kind:actor.send, file:GLOB.", json!({"selector": {"type": "string"}}), &[]),
            tool("debug_resolve_breakpoint", "Read exact FILE and LINE candidates per attached build. Incomplete or ambiguous results require inspection. Does not arm or pause.", json!({"file":{"type":"string","minLength":1,"maxLength":4096},"line":{"type":"integer","minimum":1,"maximum":4294967295u32}}), &["file","line"]),
            tool("debug_patches", "List active runtime patches with evaluation/match/emit/cohort/rate counters per instance.", json!({}), &[]),
            tool("debug_events", "Fetch new trace/log events from all instances since the previous call.", json!({"wait_ms": {"type": "integer", "description": "long-poll up to this many ms (max 5000)"}}), &[]),
            tool("debug_tree", "Actors grouped by supervisor, with incarnation, restarts and last exit reason.", json!({}), &[]),
            tool("debug_boundaries", "Supervisor/actor boundary report: cross-supervisor message edges, restart counts, restart storms and escalations.", json!({}), &[]),
            tool("debug_capabilities", "Negotiate backend semantic debugging capabilities (Core Semantic vs Physical/Linear Memory).", json!({}), &[]),
            tool("debug_inspect_actor_heap", "Read-only inspection of an actor's heap, strictly scoped by TenantVM authorization.", json!({
                "actor_id": {"type": "integer", "description": "Actor ID to inspect"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM filter within the host scope"}
            }), &["actor_id"]),
            tool("debug_inspect_allocation", "Read-only inspection of an allocation: typed value, ownership/borrow state, copy disposition, and reclamation plan.", json!({
                "allocation_id": {"type": "integer", "description": "Logical allocation ID"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM filter within the host scope"}
            }), &["allocation_id"]),
            tool("debug_explain_mutation_rejection", "Explain why mutation of an allocation is blocked at a given PC using static borrow metadata.", json!({
                "allocation_id": {"type": "integer", "description": "Logical allocation ID"},
                "site_pc": {"type": "integer", "description": "Program counter to query against static borrow intervals"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM filter within the host scope"}
            }), &["allocation_id", "site_pc"]),
        ];
        t.extend(breakpoints::read_tools());
        if self.allow_mutation {
            t.extend(breakpoints::control_tools());
            let common = json!({
                "sites": {"type": "array", "items": {"type": "string"}, "description": "site selectors, e.g. shop.atto:12, fn:Lane.*, kind:actor.send"},
                "where": {"type": "string", "description": "verified predicate over site fields and ctx.user/tenant/actor/supervisor/tag.K, e.g. attempt >= 2 && ctx.tenant == \"acme\""},
                "cohort": {"type": "string", "description": "canary cohort: all | pct:5 | users:a,b | tenants:acme | actor:T | sup:/path | tag:k=v (join with +)"},
                "ttl_secs": {"type": "integer"},
                "stages": {"type": "array", "items": {"type": "integer"}, "description": "instance rollout percentages, e.g. [10, 50, 100]"},
                "hold_secs": {"type": "integer", "description": "health hold between stages"},
                "keep_after_detach": {"type": "boolean"}
            });
            let mut log_props = common.clone();
            log_props["template"] = json!({"type": "string", "description": "log line with {field} / {ctx.user} holes"});
            log_props["level"] = json!({"type": "string"});
            t.push(tool("debug_trace", "Insert a tracepoint: emit events with declared fields at the selected sites (bounded, expiring, canary-able).", common, &["sites"]));
            t.push(tool("debug_log", "Add a log statement at runtime at the selected sites.", log_props, &["sites", "template"]));
            t.push(tool("debug_boundaries_on", "Arm supervisor/actor boundary monitoring on every instance.", json!({"ttl_secs": {"type": "integer"}}), &[]));
            t.push(tool("debug_remove", "Remove a patch by id (or all patches when omitted).", json!({"patch_id": {"type": "string"}}), &[]));
            t.push(tool("debug_jit", "Flip the compiled probe tier. threshold 0 promotes every patch immediately.", json!({"enabled": {"type": "boolean"}, "threshold": {"type": "integer"}}), &["enabled"]));
        }
        t
    }

    fn read_only_auth(&self, args: &Value) -> Result<DebugAuthContext, String> {
        let requested = args["tenant_vm"].as_str();
        let tenant = match &self.tenant_scope {
            Some(raw) => {
                let pinned = raw.to_str().filter(|v| !v.trim().is_empty())
                    .ok_or("invalid host TenantVM scope")?;
                if requested.is_some_and(|v| v != pinned) {
                    return Err("TenantVM outside host scope".into());
                }
                Some(pinned)
            }
            None => requested,
        };
        Ok(DebugAuthContext {
            principal: "mcp-client".into(),
            allowed_tenant_vm: tenant.map(String::from),
            allow_raw_memory: false,
            allow_mutation: false,
        })
    }

    fn validate_args(&self, name: &str, args: &Value) -> Result<(), String> {
        let tool = self.tools().into_iter().find(|t| t["name"] == name).ok_or("unknown tool")?;
        let schema = &tool["inputSchema"];
        for key in schema["required"].as_array().ok_or("invalid schema")? {
            if args.get(key.as_str().ok_or("invalid key")?).is_none() {
                return Err(format!("missing argument {key}"));
            }
        }
        for (key, value) in args.as_object().ok_or("expected object")? {
            let field = &schema["properties"][key.as_str()];
            let valid = match field["type"].as_str() {
                Some("string") => value.as_str().is_some_and(|v| !v.trim().is_empty()),
                Some("integer") => value.is_u64(),
                Some("number") => value.as_f64().is_some_and(|n| n >= 0.0),
                Some("boolean") => value.is_boolean(),
                Some("array") => value.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|v| {
                    match field["items"]["type"].as_str() {
                        Some("integer") => v.as_u64().is_some_and(|n| (1..=100).contains(&n)),
                        Some("string") => v.as_str().is_some_and(|s| !s.trim().is_empty()),
                        _ => false,
                    }
                })),
                _ => false,
            };
            let listed = field["enum"].as_array().is_none_or(|all| all.contains(value));
            let short = field["maxItems"].as_u64().is_none_or(|max| value.as_array().is_none_or(|a| a.len() as u64 <= max));
            if !(valid && listed && short) { return Err(format!("invalid or unknown argument {key}")); }
        }
        Ok(())
    }

    fn patch(args: &Value, action: Action) -> Result<(PatchSpec, Rollout), String> {
        let sites = args["sites"].as_array().ok_or("sites must be an array of selectors")?
            .iter().map(|s| s.as_str().ok_or("selector must be a string".to_string()).and_then(SiteSelector::parse)).collect::<Result<Vec<_>, _>>()?;
        let mut p = PatchSpec::new(sites, action);
        p.when = args["where"].as_str().map(Into::into);
        if let Some(c) = args["cohort"].as_str() { p.cohort = Cohort::parse(c)?; }
        if let Some(t) = args["ttl_secs"].as_u64() { p.ttl_secs = t; }
        if args["keep_after_detach"].as_bool() == Some(true) { p.on_detach = OnDetach::Keep; }
        p.validate()?;
        let mut plan = Rollout::default();
        if let Some(st) = args["stages"].as_array() { plan.stages = st.iter().filter_map(Value::as_u64).map(|x| x as u32).collect(); }
        if let Some(h) = args["hold_secs"].as_u64() { plan.hold = Duration::from_secs(h.min(600)); }
        Ok((p, plan))
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        if mutating(name) && !self.allow_mutation { return Err("mutating tools are disabled (start with --allow-mutation)".into()); }
        self.validate_args(name, args)?;
        if let Some(result) = self.breakpoint_call(name, args) { return result; }
        let mut sink = |_l: String| {};
        let (req, plan) = match name {
            "debug_info" => (Request::Info, Rollout::default()),
            "debug_resolve_breakpoint" => {
                let file = args["file"].as_str().ok_or("file required")?;
                let line = args["line"].as_u64().and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0).ok_or("positive source line required")?;
                return Ok(ops::resolve(&mut self.fleet, file, line));
            }
            "debug_sites" => (Request::Sites { filter: args["selector"].as_str().map(SiteSelector::parse).transpose()?, limit: 500 }, Rollout::default()),
            "debug_patches" => (Request::Patches, Rollout::default()),
            "debug_tree" => (Request::Tree, Rollout::default()),
            "debug_boundaries" => (Request::Boundaries, Rollout::default()),
            "debug_capabilities" => (Request::Capabilities, Rollout::default()),
            "debug_inspect_actor_heap" => {
                let actor_id = args["actor_id"].as_u64().ok_or("actor_id required")?;
                let auth = self.read_only_auth(args)?;
                (Request::InspectActorHeap { auth, actor_id }, Rollout::default())
            }
            "debug_inspect_allocation" => {
                let allocation_id = args["allocation_id"].as_u64().ok_or("allocation_id required")?;
                let include_physical = false;
                let auth = self.read_only_auth(args)?;
                (Request::InspectAllocation { auth, allocation_id, include_physical }, Rollout::default())
            }
            "debug_explain_mutation_rejection" => {
                let allocation_id = args["allocation_id"].as_u64().ok_or("allocation_id required")?;
                let site_pc = args["site_pc"].as_u64().ok_or("site_pc required")?;
                let auth = self.read_only_auth(args)?;
                (Request::ExplainMutationRejection { auth, allocation_id, site_pc }, Rollout::default())
            }
            "debug_events" => {
                let wait = args["wait_ms"].as_u64().unwrap_or(0).min(5000);
                let evs = self.fleet.poll(&mut self.cursors, wait);
                return Ok(json!({"events": evs.into_iter().map(|(i, e)| json!({"instance": i, "event": e})).collect::<Vec<_>>()}));
            }
            "debug_trace" => { let (p, plan) = Self::patch(args, Action::Trace)?; (Request::Apply { patch: p }, plan) }
            "debug_log" => {
                let template = args["template"].as_str().ok_or("template required")?.to_string();
                let level = args["level"].as_str().unwrap_or("info").to_string();
                let (p, plan) = Self::patch(args, Action::Log { template, level })?;
                (Request::Apply { patch: p }, plan)
            }
            "debug_boundaries_on" => {
                let mut p = commands::boundary_patch();
                if let Some(t) = args["ttl_secs"].as_u64() { p.ttl_secs = t; }
                (Request::Apply { patch: p }, Rollout::default())
            }
            "debug_remove" => (Request::Remove { patch_id: args["patch_id"].as_str().map(Into::into) }, Rollout::default()),
            "debug_jit" => (Request::SetJit { enabled: args["enabled"].as_bool().ok_or("enabled required")?, threshold: args["threshold"].as_u64() }, Rollout::default()),
            other => return Err(format!("unknown tool {other}")),
        };
        Ok(ops::exec_json(&mut self.fleet, req, &plan, &mut sink))
    }

    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let error = |id: Value, code: i64, message: &str| {
            Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
        };
        if msg["jsonrpc"] != "2.0" || method.is_empty()
            || msg.get("error").is_some() || msg.get("result").is_some()
            || id.as_ref().is_some_and(|v| !(v.is_string() || v.is_i64() || v.is_u64()))
        {
            return error(Value::Null, -32600, "invalid request");
        }
        // Decide notification handling before any fleet operation.
        let Some(id) = id else {
            if method == "notifications/initialized" && self.phase == Phase::Negotiated
                && msg.get("params").is_none_or(|p| p.as_object().is_some_and(|obj| {
                    obj.iter().all(|(k, v)| k == "_meta" && v.is_object())
                }))
            {
                self.phase = Phase::Ready;
            }
            return None;
        };
        if msg.get("params").is_some_and(|p| !p.is_object()) {
            return error(id, -32602, "invalid parameters");
        }
        if method == "initialize" {
            if self.phase != Phase::New {
                return error(id, -32600, "already initialized");
            }
            let params = &msg["params"];
            if !params["capabilities"].is_object()
                || [ &params["protocolVersion"], &params["clientInfo"]["name"],
                     &params["clientInfo"]["version"] ].iter()
                    .any(|v| v.as_str().is_none_or(str::is_empty))
            {
                return error(id, -32602, "invalid initialization parameters");
            }
            self.phase = Phase::Negotiated;
        } else if method != "ping" && self.phase != Phase::Ready {
            return error(id, -32002, "session not initialized");
        }
        let result = match method {
            "initialize" => {
                // Say which AI client is attached, for people watching the same process.
                if let Some(name) = msg["params"]["clientInfo"]["name"].as_str() {
                    self.fleet.broadcast(&Request::Identify { client: format!("{name} (MCP)") });
                }
                Ok(json!({
                "protocolVersion": match msg["params"]["protocolVersion"].as_str() {
                    Some("2024-11-05") => "2024-11-05",
                    Some("2025-03-26") => "2025-03-26",
                    _ => "2025-06-18",
                },
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "atto-debug", "version": env!("CARGO_PKG_VERSION")},
                "instructions": breakpoints::INSTRUCTIONS
            })) },
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": self.tools()})),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
                if name.is_empty() || !args.is_object() {
                    return error(id, -32602, "invalid tool parameters");
                }
                Ok(match self.call(name, &args) {
                    Ok(v) => {
                        // A rolled-back or refused rollout is a failed tool call even though the server worked.
                        let failed = v.get("error").is_some() || v["rolled_back"].as_bool() == Some(true)
                            || v["instances"].as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|i| i["ok"].as_bool() == Some(false)));
                        json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap()}], "structuredContent": v, "isError": failed})
                    }
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                })
            }
            m if m.starts_with("notifications/") => return None,
            m => Err(json!({"code": -32601, "message": format!("method not found: {m}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        })
    }

    pub fn serve<R: BufRead + Send + 'static>(mut self, input: R, mut out: impl Write) {
        // Heartbeats need the fleet between calls; lend it to the line loop and back.
        let mut fleet = std::mem::replace(&mut self.fleet, Fleet { members: Vec::new() });
        fleet.lines_with_heartbeat(input, |f, line| {
            if line.trim().is_empty() { return true; }
            std::mem::swap(&mut self.fleet, f);
            let reply = match strict_json::parse(&line) {
                Ok(msg) => self.handle(&msg),
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
            };
            std::mem::swap(&mut self.fleet, f);
            if let Some(r) = reply {
                return writeln!(out, "{r}").and_then(|_| out.flush()).is_ok();
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoint_resolution_is_read_only_and_requires_a_line() {
        let mut server = Server::new(Fleet { members: vec![] }, false);
        let tool = "debug_resolve_breakpoint";
        assert!(server.call(tool, &json!({"file":"demo.atto","line":0})).is_err());
        let result = server.call(tool, &json!({"file":"demo.atto","line":4})).unwrap();
        assert_eq!(result["armed"], false);
        assert!(server.handle(&json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":tool}})).is_none());
        assert!(matches!(commands::parse("resolve demo.atto 4"),Ok(commands::Cmd::Resolve(_,4))));
    }

    fn json_depth(v: &Value) -> usize {
        match v {
            Value::Array(a) => a.iter().map(json_depth).max().unwrap_or(0) + 1,
            Value::Object(o) => o.values().map(json_depth).max().unwrap_or(0) + 1,
            _ => 0,
        }
    }
    fn json_nodes(v: &Value) -> usize {
        1 + match v {
            Value::Array(a) => a.iter().map(json_nodes).sum(),
            Value::Object(o) => o.values().map(json_nodes).sum(),
            _ => 0,
        }
    }

    #[test]
    fn tools_list_within_atto_studio_mcp_bounds() {
        // Bounds from atto-studio-mcp: <=256 tools, names <=64 bytes and
        // [A-Za-z0-9_.:-], descriptions <=8 KiB, schemas <=64 KiB,
        // JSON depth <=16, <=4096 nodes.
        for allow_mutation in [false, true] {
            let server = Server::new(Fleet { members: Vec::new() }, allow_mutation);
            let tools = server.tools();
            assert!(tools.len() <= 256);
            for t in &tools {
                let name = t["name"].as_str().unwrap();
                assert!(name.len() <= 64 && !name.is_empty());
                assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')), "{name}");
                assert!(t["description"].as_str().unwrap().len() <= 8192, "{name}");
                assert!(t["inputSchema"].to_string().len() <= 65536, "{name}");
                assert!(json_depth(&t["inputSchema"]) <= 16, "{name}");
                assert!(json_nodes(&t["inputSchema"]) <= 4096, "{name}");
            }
        }
    }

    #[test]
    fn host_scope_and_mutations_are_checked_before_fleet_access() {
        let mut server = Server::new(Fleet { members: Vec::new() }, true);
        server.tenant_scope = Some("tenant-a".into());
        let auth = server.read_only_auth(&json!({})).unwrap();
        assert_eq!(auth.allowed_tenant_vm.as_deref(), Some("tenant-a"));
        assert!(!auth.allow_raw_memory && !auth.allow_mutation);
        for args in [
            json!({"allocation_id":1,"tenant_vm":"tenant-b"}),
            json!({"allocation_id":1,"principal":"admin"}),
            json!({"allocation_id":1,"allow_raw_memory":true}),
            json!({"allocation_id":1,"include_physical":true}),
        ] {
            assert!(server.call("debug_inspect_allocation",&args).is_err());
        }
        for bad in [json!({"patch_id":null}),json!({"patch_id":42}),json!({"patch": "x"})] {
            assert!(server.call("debug_remove",&bad).is_err());
        }
        assert!(server.call("debug_trace",&json!({"sites":["#0"],"stages":[4294967297u64]})).is_err());
        for t in server.tools() {
            let name = t["name"].as_str().unwrap();
            assert_eq!(t["annotations"]["readOnlyHint"], !mutating(name));
        }
    }

    #[test]
    fn breakpoint_arguments_are_checked_too() {
        let server = Server::new(Fleet { members: Vec::new() }, true);
        let ok = |name: &str, args: Value| server.validate_args(name, &args).is_ok();
        assert!(ok("debug_break", json!({"sites": ["shop.atto:12"], "hold_secs": 0.5, "wait_ms": 100})));
        assert!(ok("debug_step", json!({"stop_id": 1, "mode": "out"})));
        assert!(!ok("debug_break", json!({"sites": ["shop.atto:12"], "hold_secs": -1})));
        assert!(!ok("debug_break", json!({"sites": ["shop.atto:12"], "keep_after_detach": true})));
        assert!(!ok("debug_step", json!({"stop_id": 1, "mode": "back"})));
        assert!(!ok("debug_eval", json!({"stop_id": 1, "expressions": vec!["a"; 33]})));
    }

    #[test]
    fn tool_dispatch_requires_ready_session_and_id() {
        let mut server = Server::new(Fleet { members: Vec::new() }, true);
        let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        assert!(server.handle(&ready).is_none());
        assert_eq!(server.handle(&call).unwrap()["error"]["code"], -32002);
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
        }});
        assert!(server.handle(&init).unwrap()["result"].is_object());
        assert!(server.handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized",
            "params":{"_meta":false}})).is_none());
        assert_eq!(server.handle(&call).unwrap()["error"]["code"], -32002);
        assert!(server.handle(&ready).is_none());
        assert!(server.handle(&call).unwrap()["result"]["tools"].is_array());
        assert!(server.handle(&json!({"jsonrpc":"2.0","method":"tools/call",
            "params":{"name":"debug_info"}})).is_none());
        assert_eq!(server.handle(&init).unwrap()["error"]["code"], -32600);
    }

    #[test]
    fn initialize_echoes_supported_protocol_versions() {
        for version in ["2025-06-18", "2024-11-05"] {
            let mut server = Server::new(Fleet { members: Vec::new() }, false);
            let reply = server
                .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version, "capabilities":{}, "clientInfo":{"name":"test","version":"1"}}}))
                .unwrap();
            assert_eq!(reply["result"]["protocolVersion"], version);
        }
    }
}
