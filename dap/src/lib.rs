//! Thin Debug Adapter Protocol (DAP) server inside `atto-debugger.rs`.
//!
//! Exposes standard DAP requests (`initialize`, `attach`, `threads` -> Actors,
//! `scopes` -> Actor Heap / Shared Immutable Pool / TenantVM, `variables` ->
//! typed values, `disconnect`) plus namespaced Atto semantic extensions:
//! - `atto/capabilities`
//! - `atto/inspectAllocation`
//! - `atto/inspectOwnership`
//! - `atto/inspectActorHeap`
//! - `atto/inspectTenantVm`
//! - `atto/explainMutationRejection`
#![forbid(unsafe_code)]

use atto_debug_proto::{DebugAuthContext, Reply, Request};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};

/// Transport-neutral backend bridge used by `DapServer`.
pub trait DapBackend {
    fn send(&mut self, req: Request) -> Result<Reply, String>;
}

/// Content-Length framed DAP server state.
pub struct DapServer<B: DapBackend> {
    backend: B,
    auth: DebugAuthContext,
    seq: u64,
    next_var_ref: u64,
    /// Maps DAP `variablesReference` -> allocation list or actor heap target.
    var_refs: HashMap<u64, VarScope>,
}

enum VarScope {
    ActorHeap { actor_id: u64 },
    TenantVm { tenant_id: String },
    SharedImmutablePool,
}

impl<B: DapBackend> DapServer<B> {
    pub fn new(backend: B, auth: DebugAuthContext) -> Self {
        Self {
            backend,
            auth,
            seq: 1,
            next_var_ref: 1,
            var_refs: HashMap::new(),
        }
    }

    fn alloc_ref(&mut self, scope: VarScope) -> u64 {
        let id = self.next_var_ref;
        self.next_var_ref += 1;
        self.var_refs.insert(id, scope);
        id
    }

    fn ok_response(&mut self, request_seq: u64, command: &str, body: Value) -> Value {
        let seq = self.seq;
        self.seq += 1;
        json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": true,
            "command": command,
            "body": body,
        })
    }

    fn err_response(&mut self, request_seq: u64, command: &str, message: impl Into<String>) -> Value {
        let seq = self.seq;
        self.seq += 1;
        json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": false,
            "command": command,
            "message": message.into(),
        })
    }

    /// Handle a single decoded DAP JSON request message.
    pub fn handle_message(&mut self, msg: &Value) -> Option<Value> {
        if msg["type"].as_str() != Some("request") {
            return None;
        }
        let req_seq = msg["seq"].as_u64().unwrap_or(0);
        let command = msg["command"].as_str().unwrap_or("");
        let args = msg.get("arguments").cloned().unwrap_or_else(|| json!({}));

        let resp = match command {
            "initialize" => self.ok_response(
                req_seq,
                command,
                json!({
                    "supportsConfigurationDoneRequest": true,
                    "supportsEvaluateForHovers": false,
                    "supportsSetVariable": false,
                    "supportsTerminateRequest": false,
                    "attoSemanticExtensions": [
                        "atto/capabilities",
                        "atto/inspectAllocation",
                        "atto/inspectOwnership",
                        "atto/inspectActorHeap",
                        "atto/inspectTenantVm",
                        "atto/explainMutationRejection"
                    ]
                }),
            ),
            "configurationDone" => self.ok_response(req_seq, command, json!({})),
            "attach" => match self.backend.send(Request::Info) {
                Ok(Reply::Info { build, .. }) => self.ok_response(
                    req_seq,
                    command,
                    json!({ "instance": build.instance, "profile": build.profile }),
                ),
                Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                Err(e) => self.err_response(req_seq, command, e),
            },
            "threads" => match self.backend.send(Request::Tree) {
                Ok(Reply::Tree { actors }) => {
                    let threads: Vec<Value> = actors
                        .into_iter()
                        .map(|a| {
                            json!({
                                "id": a.id,
                                "name": format!("{}#{} ({})", a.actor_type, a.id, a.supervisor),
                            })
                        })
                        .collect();
                    self.ok_response(req_seq, command, json!({ "threads": threads }))
                }
                Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                Err(e) => self.err_response(req_seq, command, e),
            },
            "scopes" => {
                let actor_id = args["frameId"].as_u64().unwrap_or(0);
                let heap_ref = self.alloc_ref(VarScope::ActorHeap { actor_id });
                let shared_ref = self.alloc_ref(VarScope::SharedImmutablePool);
                let mut scopes = vec![
                    json!({
                        "name": "Actor Heap",
                        "variablesReference": heap_ref,
                        "expensive": false
                    }),
                    json!({
                        "name": "Shared Immutable Pool",
                        "variablesReference": shared_ref,
                        "expensive": false
                    }),
                ];
                if let Some(tid) = self.auth.allowed_tenant_vm.clone() {
                    let tenant_ref = self.alloc_ref(VarScope::TenantVm { tenant_id: tid.clone() });
                    scopes.push(json!({
                        "name": format!("TenantVM ({tid})"),
                        "variablesReference": tenant_ref,
                        "expensive": false
                    }));
                }
                self.ok_response(req_seq, command, json!({ "scopes": scopes }))
            }
            "variables" => {
                let var_ref = args["variablesReference"].as_u64().unwrap_or(0);
                match self.var_refs.get(&var_ref) {
                    Some(VarScope::ActorHeap { actor_id }) => {
                        let req = Request::InspectActorHeap {
                            auth: self.auth.clone(),
                            actor_id: *actor_id,
                        };
                        match self.backend.send(req) {
                            Ok(Reply::ActorHeap { snapshot }) => {
                                let vars: Vec<Value> = snapshot
                                    .allocations
                                    .into_iter()
                                    .map(|a| {
                                        let name = a
                                            .ownership
                                            .owner_binding
                                            .clone()
                                            .unwrap_or_else(|| format!("alloc#{}", a.allocation_id));
                                        json!({
                                            "name": name,
                                            "value": a.typed_value.to_string(),
                                            "type": a.type_name,
                                            "variablesReference": 0,
                                            "memoryReference": a.physical_layout.map(|p| format!("0x{:x}", p.address)),
                                        })
                                    })
                                    .collect();
                                self.ok_response(req_seq, command, json!({ "variables": vars }))
                            }
                            Ok(Reply::SemanticError { error }) => {
                                self.err_response(req_seq, command, error.to_string())
                            }
                            Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                            Ok(other) => {
                                self.err_response(req_seq, command, format!("unexpected reply: {other:?}"))
                            }
                            Err(e) => self.err_response(req_seq, command, e),
                        }
                    }
                    Some(VarScope::TenantVm { tenant_id }) => {
                        let tid = tenant_id.clone();
                        self.ok_response(
                            req_seq,
                            command,
                            json!({
                                "variables": [{
                                    "name": "tenant_vm_id",
                                    "value": tid,
                                    "type": "TenantVmId",
                                    "variablesReference": 0
                                }]
                            }),
                        )
                    }
                    Some(VarScope::SharedImmutablePool) => {
                        self.ok_response(req_seq, command, json!({ "variables": [] }))
                    }
                    None => self.err_response(req_seq, command, format!("unknown variablesReference {var_ref}")),
                }
            }
            "disconnect" => {
                let _ = self.backend.send(Request::Detach);
                self.ok_response(req_seq, command, json!({}))
            }
            // ---- Namespaced Atto semantic DAP extensions ----
            "atto/capabilities" => match self.backend.send(Request::Capabilities) {
                Ok(Reply::Capabilities { capabilities }) => {
                    self.ok_response(req_seq, command, json!({ "capabilities": capabilities }))
                }
                Ok(Reply::SemanticError { error }) => self.err_response(req_seq, command, error.to_string()),
                Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                Err(e) => self.err_response(req_seq, command, e),
            },
            "atto/inspectAllocation" => {
                let Some(allocation_id) = args["allocationId"].as_u64() else {
                    return Some(self.err_response(req_seq, command, "allocationId (u64) required"));
                };
                let include_physical = args["includePhysical"].as_bool().unwrap_or(false);
                let req = Request::InspectAllocation {
                    auth: self.auth.clone(),
                    allocation_id,
                    include_physical,
                };
                match self.backend.send(req) {
                    Ok(Reply::Allocation { snapshot }) => {
                        self.ok_response(req_seq, command, serde_json::to_value(snapshot).unwrap_or(json!({})))
                    }
                    Ok(Reply::SemanticError { error }) => self.err_response(req_seq, command, error.to_string()),
                    Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                    Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                    Err(e) => self.err_response(req_seq, command, e),
                }
            }
            "atto/inspectOwnership" => {
                let Some(allocation_id) = args["allocationId"].as_u64() else {
                    return Some(self.err_response(req_seq, command, "allocationId (u64) required"));
                };
                let req = Request::InspectAllocation {
                    auth: self.auth.clone(),
                    allocation_id,
                    include_physical: false,
                };
                match self.backend.send(req) {
                    Ok(Reply::Allocation { snapshot }) => self.ok_response(
                        req_seq,
                        command,
                        json!({
                            "allocation_id": snapshot.allocation_id,
                            "type_name": snapshot.type_name,
                            "ownership": snapshot.ownership,
                        }),
                    ),
                    Ok(Reply::SemanticError { error }) => self.err_response(req_seq, command, error.to_string()),
                    Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                    Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                    Err(e) => self.err_response(req_seq, command, e),
                }
            }
            "atto/inspectActorHeap" => {
                let Some(actor_id) = args["actorId"].as_u64() else {
                    return Some(self.err_response(req_seq, command, "actorId (u64) required"));
                };
                let req = Request::InspectActorHeap {
                    auth: self.auth.clone(),
                    actor_id,
                };
                match self.backend.send(req) {
                    Ok(Reply::ActorHeap { snapshot }) => {
                        self.ok_response(req_seq, command, serde_json::to_value(snapshot).unwrap_or(json!({})))
                    }
                    Ok(Reply::SemanticError { error }) => self.err_response(req_seq, command, error.to_string()),
                    Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                    Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                    Err(e) => self.err_response(req_seq, command, e),
                }
            }
            "atto/inspectTenantVm" => {
                let requested = args["tenantId"].as_str().map(String::from);
                if let Err(err) = self.auth.authorize_tenant(requested.as_deref()) {
                    return Some(self.err_response(req_seq, command, err.to_string()));
                }
                match self.backend.send(Request::Tree) {
                    Ok(Reply::Tree { actors }) => self.ok_response(
                        req_seq,
                        command,
                        json!({
                            "tenant_vm_id": requested.or_else(|| self.auth.allowed_tenant_vm.clone()),
                            "actor_count": actors.len(),
                            "actors": actors,
                        }),
                    ),
                    Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                    Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                    Err(e) => self.err_response(req_seq, command, e),
                }
            }
            "atto/explainMutationRejection" => {
                let Some(allocation_id) = args["allocationId"].as_u64() else {
                    return Some(self.err_response(req_seq, command, "allocationId (u64) required"));
                };
                let Some(site_pc) = args["sitePc"].as_u64() else {
                    return Some(self.err_response(req_seq, command, "sitePc (u64) required"));
                };
                let req = Request::ExplainMutationRejection {
                    auth: self.auth.clone(),
                    allocation_id,
                    site_pc,
                };
                match self.backend.send(req) {
                    Ok(Reply::MutationDiagnostic { diagnostic }) => {
                        self.ok_response(req_seq, command, serde_json::to_value(diagnostic).unwrap_or(json!({})))
                    }
                    Ok(Reply::SemanticError { error }) => self.err_response(req_seq, command, error.to_string()),
                    Ok(Reply::Error { message }) => self.err_response(req_seq, command, message),
                    Ok(other) => self.err_response(req_seq, command, format!("unexpected reply: {other:?}")),
                    Err(e) => self.err_response(req_seq, command, e),
                }
            }
            other => self.err_response(req_seq, command, format!("unsupported DAP command `{other}`")),
        };
        Some(resp)
    }

    /// Run a standard Content-Length framed DAP loop over `reader` / `writer`.
    pub fn serve<R: BufRead, W: Write>(&mut self, mut reader: R, mut writer: W) -> io::Result<()> {
        while let Some(msg) = read_dap_message(&mut reader)? {
            let is_disconnect = msg["command"].as_str() == Some("disconnect");
            if let Some(resp) = self.handle_message(&msg) {
                write_dap_message(&mut writer, &resp)?;
            }
            if is_disconnect {
                break;
            }
        }
        Ok(())
    }
}

/// Read one `Content-Length: N\r\n\r\n<json>` DAP frame. Returns `Ok(None)` on clean EOF.
pub fn read_dap_message<R: BufRead>(r: &mut R) -> io::Result<Option<Value>> {
    let mut content_len: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line)?;
        if n == 0 {
            return if saw_header {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated DAP headers"))
            } else {
                Ok(None)
            };
        }
        saw_header = true;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("Content-Length") {
                content_len = Some(v.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
                })?);
            }
        }
    }
    let len = content_len.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header")
    })?;
    if len > atto_debug_proto::MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "DAP frame too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write one `Content-Length: N\r\n\r\n<json>` DAP frame.
pub fn write_dap_message<W: Write>(w: &mut W, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use atto_debug_proto::{
        ActorHeapSnapshot, ActorInfo, AllocationProvenance, AllocationSnapshot, CopyDisposition,
        DebugCapability, OwnershipState, ReclamationPlan,
    };

    struct MockBackend;

    impl DapBackend for MockBackend {
        fn send(&mut self, req: Request) -> Result<Reply, String> {
            match req {
                Request::Capabilities => Ok(Reply::Capabilities {
                    capabilities: vec![
                        DebugCapability::CoreSemanticInspection,
                        DebugCapability::TenantVmIsolation,
                        DebugCapability::StaticOwnershipMetadata,
                    ],
                }),
                Request::Tree => Ok(Reply::Tree {
                    actors: vec![ActorInfo {
                        id: 7,
                        actor_type: "OrderActor".into(),
                        supervisor: "/root/orders".into(),
                        incarnation: 1,
                        restarts: 0,
                        alive: true,
                        last_exit: None,
                    }],
                }),
                Request::InspectActorHeap { actor_id, .. } => Ok(Reply::ActorHeap {
                    snapshot: ActorHeapSnapshot {
                        actor_id,
                        actor_type: "OrderActor".into(),
                        tenant_vm_id: Some("tenant-a".into()),
                        live_allocation_count: 1,
                        total_logical_bytes: 32,
                        allocations: vec![AllocationSnapshot {
                            allocation_id: 42,
                            actor_heap_id: Some(actor_id),
                            tenant_vm_id: Some("tenant-a".into()),
                            type_name: "Order".into(),
                            logical_size_bytes: 32,
                            typed_value: json!({"id": 42}),
                            ownership: OwnershipState {
                                owner_actor_id: Some(actor_id),
                                owner_binding: Some("ord".into()),
                                exclusive_borrower: None,
                                shared_reader_actors: vec![7, 9],
                                mutation_blocked_reason: Some("shared immutably".into()),
                                provenance: AllocationProvenance {
                                    source_file: "orders.atto".into(),
                                    line: 12,
                                    column: 5,
                                    copy_kind: CopyDisposition::CopyElidedByCompiler,
                                },
                                reclamation: ReclamationPlan::CompilerManagedDrop {
                                    drop_site_file: "orders.atto".into(),
                                    drop_site_line: 40,
                                },
                            },
                            physical_layout: None,
                        }],
                    },
                }),
                Request::InspectAllocation { allocation_id, .. } => Ok(Reply::Allocation {
                    snapshot: AllocationSnapshot {
                        allocation_id,
                        actor_heap_id: Some(7),
                        tenant_vm_id: Some("tenant-a".into()),
                        type_name: "Order".into(),
                        logical_size_bytes: 32,
                        typed_value: json!({"id": allocation_id}),
                        ownership: OwnershipState {
                            owner_actor_id: Some(7),
                            owner_binding: Some("ord".into()),
                            exclusive_borrower: None,
                            shared_reader_actors: vec![7, 9],
                            mutation_blocked_reason: Some("shared immutably".into()),
                            provenance: AllocationProvenance {
                                source_file: "orders.atto".into(),
                                line: 12,
                                column: 5,
                                copy_kind: CopyDisposition::CopyElidedByCompiler,
                            },
                            reclamation: ReclamationPlan::CompilerManagedDrop {
                                drop_site_file: "orders.atto".into(),
                                drop_site_line: 40,
                            },
                        },
                        physical_layout: None,
                    },
                }),
                Request::Detach => Ok(Reply::Detached { reverted: vec![] }),
                _ => Ok(Reply::Error { message: "unhandled".into() }),
            }
        }
    }

    #[test]
    fn dap_framing_and_custom_semantic_requests() {
        let mut input = Vec::new();
        for msg in [
            json!({"seq": 1, "type": "request", "command": "initialize"}),
            json!({"seq": 2, "type": "request", "command": "threads"}),
            json!({"seq": 3, "type": "request", "command": "atto/capabilities"}),
            json!({"seq": 4, "type": "request", "command": "atto/inspectOwnership", "arguments": {"allocationId": 42}}),
            json!({"seq": 5, "type": "request", "command": "atto/inspectTenantVm", "arguments": {"tenantId": "tenant-b"}}),
            json!({"seq": 6, "type": "request", "command": "disconnect"}),
        ] {
            write_dap_message(&mut input, &msg).unwrap();
        }

        let auth = DebugAuthContext::tenant_read_only("ide", "tenant-a");
        let mut server = DapServer::new(MockBackend, auth);
        let mut output = Vec::new();
        server.serve(io::Cursor::new(input), &mut output).unwrap();

        let mut reader = io::Cursor::new(output);
        let mut replies = Vec::new();
        while let Some(m) = read_dap_message(&mut reader).unwrap() {
            replies.push(m);
        }
        assert_eq!(replies.len(), 6);
        assert_eq!(replies[0]["success"], true);
        assert_eq!(replies[1]["body"]["threads"][0]["id"], 7);
        assert_eq!(replies[2]["body"]["capabilities"][0], "core_semantic_inspection");
        assert_eq!(replies[3]["body"]["ownership"]["owner_actor_id"], 7);
        // Cross-tenant inspectTenantVm must be denied by TenantVM isolation
        assert_eq!(replies[4]["success"], false);
        assert!(replies[4]["message"].as_str().unwrap().contains("PERMISSION_DENIED"));
        assert_eq!(replies[5]["success"], true);
    }
}
