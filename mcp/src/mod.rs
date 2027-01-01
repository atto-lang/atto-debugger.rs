//! `atto-debug mcp`: Model Context Protocol server over stdio (newline-delimited
//! JSON-RPC 2.0). Read-only tools are always available; tools that change a
//! running process (patches, JIT switch) exist only with `--allow-mutation`,
//! and even then can only apply verified, bounded, expiring probe patches.

use crate::commands;
use crate::fleet::{Fleet, Rollout};
use crate::ops;
use atto_debug_proto::{Action, Cohort, DebugAuthContext, OnDetach, PatchSpec, Request, SiteSelector};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::time::Duration;

pub struct Server {
    fleet: Fleet,
    allow_mutation: bool,
    cursors: HashMap<String, u64>,
}

fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": props, "required": required}})
}

impl Server {
    pub fn new(fleet: Fleet, allow_mutation: bool) -> Self { Self { fleet, allow_mutation, cursors: HashMap::new() } }

    fn tools(&self) -> Vec<Value> {
        let mut t = vec![
            tool("debug_info", "Build identity, profile, JIT state, armed sites and dropped-event counts for every attached instance.", json!({}), &[]),
            tool("debug_resolve_breakpoint", "Read exact FILE and LINE candidates per attached build. Incomplete or ambiguous results require inspection. Does not arm or pause.", json!({"file":{"type":"string","minLength":1,"maxLength":4096},"line":{"type":"integer","minimum":1,"maximum":4294967295u32}}), &["file","line"]),
            tool("debug_sites", "List compiler-emitted probe sites and their readable fields. Selector: #N, id:SEMANTIC, fn:GLOB, kind:actor.send, file:GLOB.", json!({"selector": {"type": "string"}}), &[]),
            tool("debug_patches", "List active runtime patches with evaluation/match/emit/cohort/rate counters per instance.", json!({}), &[]),
            tool("debug_events", "Fetch new trace/log events from all instances since the previous call.", json!({"wait_ms": {"type": "integer", "description": "long-poll up to this many ms (max 5000)"}}), &[]),
            tool("debug_tree", "Actors grouped by supervisor, with incarnation, restarts and last exit reason.", json!({}), &[]),
            tool("debug_boundaries", "Supervisor/actor boundary report: cross-supervisor message edges, restart counts, restart storms and escalations.", json!({}), &[]),
            tool("debug_capabilities", "Negotiate backend semantic debugging capabilities (Core Semantic vs Physical/Linear Memory).", json!({}), &[]),
            tool("debug_inspect_actor_heap", "Read-only inspection of an actor's heap, strictly scoped by TenantVM authorization.", json!({
                "actor_id": {"type": "integer", "description": "Actor ID to inspect"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM isolation scope"},
                "principal": {"type": "string", "description": "Caller principal identity"}
            }), &["actor_id"]),
            tool("debug_inspect_allocation", "Read-only inspection of an allocation: typed value, ownership/borrow state, copy disposition, and reclamation plan.", json!({
                "allocation_id": {"type": "integer", "description": "Logical allocation ID"},
                "include_physical": {"type": "boolean", "description": "Request native physical layout (requires PhysicalRawMemoryRead capability)"},
                "allow_raw_memory": {"type": "boolean", "description": "Session raw-memory permission flag"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM isolation scope"},
                "principal": {"type": "string", "description": "Caller principal identity"}
            }), &["allocation_id"]),
            tool("debug_explain_mutation_rejection", "Explain why mutation of an allocation is blocked at a given PC using static borrow metadata.", json!({
                "allocation_id": {"type": "integer", "description": "Logical allocation ID"},
                "site_pc": {"type": "integer", "description": "Program counter to query against static borrow intervals"},
                "tenant_vm": {"type": "string", "description": "Optional TenantVM isolation scope"},
                "principal": {"type": "string", "description": "Caller principal identity"}
            }), &["allocation_id", "site_pc"]),
        ];
        if self.allow_mutation {
            t.push(tool("debug_set_breakpoint", "Arm one exact site on one enrolled runtime until hit or expiry.", json!({"file":{"type":"string","minLength":1,"maxLength":4096},"line":{"type":"integer","minimum":1,"maximum":4294967295u32}}), &["file","line"]));
            t.push(tool("debug_stopped", "Inspect the current session's one-shot stop.", json!({}), &[]));
            t.push(tool("debug_continue", "Resume this session's stopped task.", json!({}), &[]));
            t.push(tool("debug_clear_breakpoint", "Cancel this session's pending breakpoint.", json!({}), &[]));
            let common = json!({
                "sites": {"type": "array", "items": {"type": "string"}, "description": "site selectors"},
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

    fn read_only_auth(args: &Value) -> DebugAuthContext {
        DebugAuthContext {
            principal: args["principal"].as_str().unwrap_or("mcp-client").into(),
            allowed_tenant_vm: args["tenant_vm"].as_str().map(String::from),
            allow_raw_memory: args["allow_raw_memory"].as_bool().unwrap_or(false),
            allow_mutation: false,
        }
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
        use commands::Breakpoint;
        let mutating = matches!(name, "debug_set_breakpoint" | "debug_stopped" | "debug_continue" | "debug_clear_breakpoint" | "debug_trace" | "debug_log" | "debug_boundaries_on" | "debug_remove" | "debug_jit");
        if mutating && !self.allow_mutation { return Err("mutating tools are disabled (start with --allow-mutation)".into()); }
        let mut sink = |_l: String| {};
        let (req, plan) = match name {
            "debug_info" => (Request::Info, Rollout::default()),
            "debug_stopped" => return ops::breakpoint(&mut self.fleet, Breakpoint::Inspect),
            "debug_continue" => return ops::breakpoint(&mut self.fleet, Breakpoint::Resume),
            "debug_clear_breakpoint" => return ops::breakpoint(&mut self.fleet, Breakpoint::Clear),
            "debug_set_breakpoint" | "debug_resolve_breakpoint" => {
                let file = args["file"].as_str().ok_or("file required")?;
                let line = args["line"].as_u64().and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0).ok_or("positive source line required")?;
                if name == "debug_set_breakpoint" {
                    if file.is_empty() || file.len() > 4096 { return Err("invalid file".into()); }
                    return ops::breakpoint(&mut self.fleet, Breakpoint::Arm(file.into(), line));
                }
                return Ok(ops::resolve(&mut self.fleet, file, line));
            }
            "debug_sites" => (Request::Sites { filter: args["selector"].as_str().map(SiteSelector::parse).transpose()?, limit: 500 }, Rollout::default()),
            "debug_patches" => (Request::Patches, Rollout::default()),
            "debug_tree" => (Request::Tree, Rollout::default()),
            "debug_boundaries" => (Request::Boundaries, Rollout::default()),
            "debug_capabilities" => (Request::Capabilities, Rollout::default()),
            "debug_inspect_actor_heap" => {
                let actor_id = args["actor_id"].as_u64().ok_or("actor_id required")?;
                let auth = Self::read_only_auth(args);
                (Request::InspectActorHeap { auth, actor_id }, Rollout::default())
            }
            "debug_inspect_allocation" => {
                let allocation_id = args["allocation_id"].as_u64().ok_or("allocation_id required")?;
                let include_physical = args["include_physical"].as_bool().unwrap_or(false);
                let auth = Self::read_only_auth(args);
                (Request::InspectAllocation { auth, allocation_id, include_physical }, Rollout::default())
            }
            "debug_explain_mutation_rejection" => {
                let allocation_id = args["allocation_id"].as_u64().ok_or("allocation_id required")?;
                let site_pc = args["site_pc"].as_u64().ok_or("site_pc required")?;
                let auth = Self::read_only_auth(args);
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
        // Notifications have no result channel and cannot authorize tool calls.
        if msg["method"] == "tools/call" {
            let id = msg.get("id")?;
            if !(id.is_string() || id.is_i64() || id.is_u64()) || msg["jsonrpc"] != "2.0" {
                return Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request"}}));
            }
        }
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "atto-debug", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Live debugger for Atto runtimes. Start with debug_info and debug_sites; probe expressions can only read declared site fields and request context."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": self.tools()})),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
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
        let id = id?;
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
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(msg) => self.handle(&msg),
                Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
            };
            std::mem::swap(&mut self.fleet, f);
            if let Some(r) = reply {
                let _ = writeln!(out, "{r}");
                let _ = out.flush();
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_require_permission_and_one_runtime() {
        for name in ["debug_set_breakpoint", "debug_stopped", "debug_continue", "debug_clear_breakpoint"] {
            for allowed in [false, true] {
                let mut server = Server::new(Fleet { members: Vec::new() }, allowed);
                assert_eq!(server.tools().iter().any(|v| v["name"] == name), allowed);
                let error = server.call(name, &json!({"file":"demo.atto","line":4})).unwrap_err();
                assert!(error.contains(if allowed { "exactly one" } else { "disabled" }));
            }
        }
        assert!(commands::parse("break demo.atto 0").is_err());
    }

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
    fn initialize_echoes_supported_protocol_versions() {
        let mut server = Server::new(Fleet { members: Vec::new() }, false);
        for version in ["2025-06-18", "2024-11-05"] {
            let reply = server
                .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version}}))
                .unwrap();
            assert_eq!(reply["result"]["protocolVersion"], version);
        }
    }
}
