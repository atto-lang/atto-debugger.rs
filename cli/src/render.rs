//! Terminal rendering of replies.

use atto_debug_proto::{Event, Reply, Stop};
use std::fmt::Write;

pub fn reply(r: &Reply) -> String {
    let mut o = String::new();
    match r {
        Reply::Hello { build, session, .. } => { let _ = writeln!(o, "attached {} ({}) session {session}", build.instance, build.profile); }
        Reply::Info { build, jit, sites, armed_sites, patches, events_dropped, breakpoints_allowed, held_threads, clients } => {
            let _ = writeln!(o, "instance  {}  pid {}  boot {}", build.instance, build.pid, build.boot_id);
            let _ = writeln!(o, "build     {}  profile {}  manifest {}", build.compiler, build.profile, short(&build.static_manifest_sha256));
            let _ = writeln!(o, "sites     {sites} total, {armed_sites} armed;  patches {patches};  events dropped {events_dropped}");
            let _ = writeln!(o, "jit       {} (threshold {}, {} compiled)", if jit.enabled { "on" } else { "off" }, jit.threshold, jit.compiled_patches);
            let _ = writeln!(o, "breaks    {}, {held_threads} thread(s) held", if *breakpoints_allowed { "allowed" } else { "off (start the process with ATTO_DEBUG_BREAK=1)" });
            for c in clients { let _ = writeln!(o, "client    {} ({})", c.client, if c.controls { "controls" } else { "watches" }); }
        }
        Reply::Sites { sites, total, .. } => {
            for s in sites {
                let fields: Vec<String> = s.fields.iter().map(|f| format!("{}:{:?}", f.name, f.ty).to_lowercase()).collect();
                let _ = writeln!(o, "#{:<4} {:<20} {:<28} {}:{}  [{}]", s.ordinal, s.kind.as_str(), s.symbol, s.file, s.line, fields.join(", "));
            }
            if *total > sites.len() { let _ = writeln!(o, "… {} more", total - sites.len()); }
        }
        Reply::Applied { patch_id, sites, tier, replaced } => {
            let _ = writeln!(o, "{} patch {patch_id} on {} site(s) {:?}  tier {:?}", if *replaced { "replaced" } else { "applied" }, sites.len(), sites, tier);
        }
        Reply::Removed { removed } => { let _ = writeln!(o, "removed {}", if removed.is_empty() { "nothing".into() } else { removed.join(", ") }); }
        Reply::Patches { patches } => {
            if patches.is_empty() { let _ = writeln!(o, "no patches"); }
            for p in patches {
                let _ = writeln!(o, "{:<10} {:<9?} {:<12?} eval {:>8} match {:>7} emit {:>7}  cohort-out {:>6} sampled {:>6} rate-ltd {:>6}  ttl {}s  {:?}{}",
                    p.id, p.state, p.tier, p.evaluated, p.matched, p.emitted, p.outside_cohort, p.sampled_out, p.rate_limited,
                    p.expires_in_ms / 1000, p.action, p.when.as_ref().map(|w| format!(" where {w}")).unwrap_or_default());
            }
        }
        Reply::Jit { state, promoted } => {
            let _ = writeln!(o, "jit {} threshold {}  compiled patches {}{}", if state.enabled { "on" } else { "off" }, state.threshold, state.compiled_patches,
                if promoted.is_empty() { String::new() } else { format!("  promoted now: {}", promoted.join(", ")) });
        }
        Reply::Events { events, dropped, .. } => {
            for e in events { o.push_str(&event(e)); o.push('\n'); }
            if *dropped > 0 { let _ = writeln!(o, "({dropped} events dropped by the agent so far)"); }
        }
        Reply::Tree { actors } => {
            let mut by_sup: std::collections::BTreeMap<&str, Vec<_>> = Default::default();
            for a in actors { by_sup.entry(a.supervisor.as_str()).or_default().push(a); }
            if actors.is_empty() { let _ = writeln!(o, "no actors observed (run `boundaries on` or the runtime has no tree provider)"); }
            for (sup, list) in by_sup {
                let _ = writeln!(o, "{sup}");
                for a in list {
                    let _ = writeln!(o, "  {} #{} inc {} restarts {} {}{}", a.actor_type, a.id, a.incarnation, a.restarts,
                        if a.alive { "alive" } else { "dead" }, a.last_exit.as_ref().map(|r| format!(" ({r})")).unwrap_or_default());
                }
            }
        }
        Reply::Boundaries { report } => {
            if !report.monitoring { let _ = writeln!(o, "boundary monitoring is off (run `boundaries on`)"); }
            let _ = writeln!(o, "cross-supervisor message edges:");
            for e in &report.edges {
                let _ = writeln!(o, "  {} ({}) -> {} ({})  {} msgs", e.from_supervisor, e.from_actor_type, e.to_supervisor, e.to_actor_type, e.messages);
            }
            let _ = writeln!(o, "restarts (storm = {}+ in {}s):", report.storm_threshold, report.storm_window_secs);
            for r in &report.restarts {
                let _ = writeln!(o, "  {} {}  restarts {} recent {} escalations {}{}", r.supervisor, r.actor_type, r.restarts, r.recent, r.escalations,
                    r.last_reason.as_ref().map(|x| format!("  last: {x}")).unwrap_or_default());
            }
            for f in &report.findings { let _ = writeln!(o, "  ! {f}"); }
            if report.lost_observations > 0 { let _ = writeln!(o, "  ({} boundary observations lost to contention; counts are lower bounds)", report.lost_observations); }
        }
        Reply::Capabilities { capabilities } => {
            let names: Vec<String> = capabilities.iter().map(|c| format!("{c:?}")).collect();
            let _ = writeln!(o, "capabilities: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
        }
        Reply::ActorHeap { snapshot } => {
            let _ = writeln!(
                o,
                "actor #{} ({}) tenant={}  allocations={}  logical_bytes={}",
                snapshot.actor_id,
                snapshot.actor_type,
                snapshot.tenant_vm_id.as_deref().unwrap_or("host"),
                snapshot.live_allocation_count,
                snapshot.total_logical_bytes
            );
            for a in &snapshot.allocations {
                let _ = writeln!(
                    o,
                    "  alloc #{} {} ({} B) owner={:?} readers={:?}",
                    a.allocation_id, a.type_name, a.logical_size_bytes, a.ownership.owner_actor_id, a.ownership.shared_reader_actors
                );
            }
        }
        Reply::Allocation { snapshot } => {
            let _ = writeln!(
                o,
                "alloc #{} {} ({} B) tenant={}  owner={:?}  copy={:?}  reclaim={:?}",
                snapshot.allocation_id,
                snapshot.type_name,
                snapshot.logical_size_bytes,
                snapshot.tenant_vm_id.as_deref().unwrap_or("host"),
                snapshot.ownership.owner_actor_id,
                snapshot.ownership.provenance.copy_kind,
                snapshot.ownership.reclamation
            );
            if let Some(p) = &snapshot.physical_layout {
                let _ = writeln!(o, "  physical 0x{:x} align={} pad={} bytes={}", p.address, p.alignment, p.padding_bytes, p.raw_bytes_hex);
            }
        }
        Reply::MutationDiagnostic { diagnostic } => {
            let _ = writeln!(
                o,
                "alloc #{} @ 0x{:x} mutation_allowed={}  {}",
                diagnostic.allocation_id, diagnostic.site_pc, diagnostic.mutation_allowed, diagnostic.reason
            );
        }
        Reply::Identified => { let _ = writeln!(o, "ok"); }
        Reply::Stops { stops } => {
            if stops.is_empty() { let _ = writeln!(o, "no thread is held"); }
            for s in stops { o.push_str(&stop(s)); }
        }
        Reply::Resumed { resumed } if resumed.is_empty() => { let _ = writeln!(o, "no thread is held"); }
        Reply::Resumed { resumed } => { let _ = writeln!(o, "resumed {}", resumed.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")); }
        Reply::Stepped { stop: Some(s) } => o.push_str(&stop(s)),
        Reply::Stepped { stop: None } => { let _ = writeln!(o, "the thread is running; it has not reached another statement yet (see `stops`)"); }
        Reply::Evaluated { value } => { let _ = writeln!(o, "{value}"); }
        Reply::SemanticError { error } => { let _ = writeln!(o, "semantic error: {error}"); }
        Reply::Pong { session_expires_ms } => { let _ = writeln!(o, "pong (lease {}s)", session_expires_ms / 1000); }
        Reply::Detached { reverted } => { let _ = writeln!(o, "detached; reverted {}", if reverted.is_empty() { "nothing".into() } else { reverted.join(", ") }); }
        Reply::Error { message } => { let _ = writeln!(o, "error: {message}"); }
    }
    o
}

const FRAMES: usize = 8;
fn base(file: &str) -> &str { file.rsplit('/').next().unwrap_or(file) }

/// A held thread, as a person reads it.
pub fn stop(s: &Stop) -> String {
    let mut o = format!("stop {}  {}  {}:{}  on {}  (runs on in {}s)\n", s.id, s.symbol, base(&s.file), s.line, s.thread, s.resumes_in_ms.div_ceil(1000));
    for (k, v) in &s.fields { let _ = writeln!(o, "    {k} = {v}"); }
    for (i, f) in s.stack.iter().take(FRAMES).enumerate() { let _ = writeln!(o, "  #{i} {}  {}:{}", f.symbol, base(&f.file), f.line); }
    if s.stack.len() > FRAMES { let _ = writeln!(o, "  … {} more", s.stack.len() - FRAMES); }
    o
}

pub fn event(e: &Event) -> String {
    let ctx: Vec<String> = e.ctx.iter().map(|(k, v)| format!("{k}={}", plain(v))).collect();
    match &e.message {
        Some(m) => format!("[{}] {} {} #{} {}  {m}  ({})", e.seq, e.level.as_deref().unwrap_or("info"), e.patch, e.site, e.symbol, ctx.join(" ")),
        None => {
            let f: Vec<String> = e.fields.iter().map(|(k, v)| format!("{k}={}", plain(v))).collect();
            format!("[{}] {} #{} {} {}  {}  ({})", e.seq, e.patch, e.site, e.kind.as_str(), e.symbol, f.join(" "), ctx.join(" "))
        }
    }
}

fn plain(v: &serde_json::Value) -> String { match v { serde_json::Value::String(s) => s.clone(), v => v.to_string() } }
fn short(s: &str) -> &str { &s[..s.len().min(12)] }
