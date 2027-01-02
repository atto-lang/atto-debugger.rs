//! Execute a request against a fleet (a single attach is a fleet of one) and
//! produce either terminal text or JSON for the web console and MCP.

use crate::fleet::{Fleet, Outcome, Rollout};
use crate::render;
use atto_debug_proto::{site::names_file, Reply, Request, SiteKind};
use serde_json::{json, Value};

pub fn is_mutation(req: &Request) -> bool {
    matches!(req, Request::Apply { .. } | Request::Remove { .. } | Request::SetJit { .. } | Request::Detach
        | Request::Resume { .. } | Request::Step { .. })
}

fn outcome_json(o: &Outcome) -> Value {
    match o {
        Outcome::Applied { stage, sites } => json!({"status": "applied", "stage": stage, "sites": sites}),
        Outcome::NotSelected => json!({"status": "not_selected"}),
        Outcome::Failed(e) => json!({"status": "failed", "error": e}),
        Outcome::RolledBack => json!({"status": "rolled_back"}),
        Outcome::Unreachable(e) => json!({"status": "unreachable", "error": e}),
    }
}

pub fn exec_json(fleet: &mut Fleet, req: Request, plan: &Rollout, log: &mut dyn FnMut(String)) -> Value {
    if let Request::Apply { patch } = req {
        return match fleet.rollout(patch, plan, log) {
            Ok(r) => json!({
                "patch_id": r.patch_id, "rolled_back": r.rolled_back, "reason": r.reason,
                "instances": r.outcomes.iter().map(|(n, o)| json!({"instance": n, "outcome": outcome_json(o)})).collect::<Vec<_>>(),
            }),
            Err(e) => json!({"error": e}),
        };
    }
    let results = fleet.broadcast(&req);
    json!({"instances": results.into_iter().map(|(n, r)| match r {
        Ok(reply) => json!({"instance": n, "ok": true, "reply": reply}),
        Err(e) => json!({"instance": n, "ok": false, "error": e}),
    }).collect::<Vec<_>>()})
}

/// Ask the instance that holds a thread. `instance` may be left out while only one is attached.
pub fn held_json(fleet: &mut Fleet, instance: Option<&str>, req: Request) -> Result<Value, String> {
    let (name, reply) = fleet.one(instance, req)?;
    Ok(json!({"instance": name, "reply": reply}))
}

pub fn held_text(fleet: &mut Fleet, instance: Option<&str>, req: Request) -> String {
    fleet.one(instance, req).map_or_else(|e| format!("error: {e}\n"), |(_, r)| render::reply(&r))
}

pub fn exec_text(fleet: &mut Fleet, req: Request, plan: &Rollout) -> String {
    let multi = fleet.members.len() > 1;
    if let Request::Apply { patch } = req {
        let mut out = String::new();
        let mut log = |l: String| { if multi { out.push_str(&format!("  {l}\n")); } };
        let res = fleet.rollout(patch, plan, &mut log);
        return match res {
            Ok(r) => {
                for (n, o) in &r.outcomes {
                    let line = match o {
                        Outcome::Applied { stage, sites } => format!("applied patch {} on {sites} site(s){}", r.patch_id, if multi { format!(" (stage {stage})") } else { String::new() }),
                        Outcome::NotSelected => "not selected (outside instance canary)".into(),
                        Outcome::Failed(e) => format!("failed: {e}"),
                        Outcome::RolledBack => "rolled back".into(),
                        Outcome::Unreachable(e) => format!("unreachable: {e}"),
                    };
                    out.push_str(&if multi { format!("{n}: {line}\n") } else { format!("{line}\n") });
                }
                if r.rolled_back { out.push_str(&format!("ROLLED BACK: {}\n", r.reason.unwrap_or_default())); }
                out
            }
            Err(e) => format!("error: {e}\n"),
        };
    }
    let mut out = String::new();
    for (n, r) in fleet.broadcast(&req) {
        let text = match r { Ok(reply) => render::reply(&reply), Err(e) => render::reply(&Reply::Error { message: e }) };
        if multi {
            out.push_str(&format!("== {n}\n"));
        }
        out.push_str(&text);
    }
    out
}

/// Resolve separately on each connection. Never silently choose the next line.
pub fn resolve(fleet: &mut Fleet, file: &str, line: u32) -> Value {
    if file.is_empty() || file.len() > 4096 || line == 0 {
        return json!({"error":"expected file and positive line"});
    }
    let mut instances = Vec::new();
    for member in &mut fleet.members {
        let name = member.instance().to_owned();
        let result = match &mut member.client {
            Ok(client) => match client.ok(Request::Sites { filter: None, limit: 500 }) {
                Ok(Reply::Sites { sites, total, .. }) => {
                    let complete = sites.len() == total;
                    let on_line: Vec<_> = sites.iter().filter(|s| s.line == line && names_file(file, &s.file)).collect();
                    // `break FILE:LINE` holds at the statement, not at a function entry on the same line.
                    let statement = on_line.iter().any(|s| s.kind == SiteKind::Statement);
                    let candidates: Vec<_> = on_line.into_iter().filter(|s| !statement || s.kind == SiteKind::Statement).collect();
                    let status = if !complete { "incomplete" } else {
                        match candidates.len() { 0 => "unavailable", 1 => "exact", _ => "ambiguous" }
                    };
                    json!({"instance":name,"ok":true,"build":client.build,"status":status,
                           "sites":candidates,"catalog_total":total})
                }
                _ => json!({"instance":name,"ok":false,"error":"site catalog unavailable"}),
            },
            Err(_) => json!({"instance":name,"ok":false,"error":"disconnected"}),
        };
        instances.push(result);
    }
    json!({"instances":instances,"file":file,"line":line,"armed":false})
}
