//! The debug agent for native Atto programs.
//!
//! `atto-llvm --emit-debug-probes --debug-agent=libatto_debug_native.a` links
//! this library into a program. The C ABI is `runtime/debug_probes_v1.h` in
//! atto-source.llvm. Unless `ATTO_DEBUG` is set when the program starts, no
//! thread, socket or allocation is made here and every line stays unarmed.
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `ATTO_DEBUG` | `auto` (a private socket found by pid), `unix:PATH`, `tcp:HOST:PORT`, `connect:...`; default off |
//! | `ATTO_DEBUG_BREAK` | `1` lets a debugger hold threads at breakpoints; default off |
//! | `ATTO_DEBUG_TOKEN` | required for any address that is not loopback |
//! | `ATTO_DEBUG_INSTANCE` | the name shown to debuggers |

use atto_debug_agent::{discovery, transport, Agent, AgentConfig};
use atto_debug_proto::{BuildIdentity, FieldTy, RequestCtx, SiteDecl, SourceFile, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// Deepest call stack reported to a debugger.
const MAX_FRAMES: usize = 64;
/// A broken frame list must not loop for ever.
const MAX_DEPTH: usize = 1 << 20;

#[repr(C)]
pub struct ImageV1 {
    abi_version: u32,
    site_count: u32,
    armed: *const AtomicU8,
    manifest: *const u8,
    manifest_len: u64,
}

#[repr(C)]
pub struct FrameV1 {
    previous: *const FrameV1,
    function_site: u32,
    current_site: u32,
}

#[derive(serde::Deserialize)]
struct Manifest { format: String, compiler: String, file: String, source_sha256: String, sites: Vec<SiteDecl> }

static AGENT: OnceLock<Arc<Agent>> = OnceLock::new();

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

fn build_agent(manifest: &[u8], site_count: u32) -> Result<Arc<Agent>, String> {
    let m: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("site table: {e}"))?;
    if m.format != "atto-debug-image-v1" { return Err(format!("site table format `{}` is not supported", m.format)); }
    if m.sites.len() != site_count as usize || m.sites.iter().enumerate().any(|(i, s)| s.ordinal as usize != i) {
        return Err("site table does not match the program".into());
    }
    let pid = std::process::id();
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let stem = std::path::Path::new(&m.file).file_stem().map_or_else(|| "atto".into(), |s| s.to_string_lossy().into_owned());
    let build = BuildIdentity {
        compiler: m.compiler, static_manifest_sha256: hex(&Sha256::digest(manifest)), profile: "native-debug".into(),
        instance: std::env::var("ATTO_DEBUG_INSTANCE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{stem}-{pid}")),
        boot_id: format!("{pid}-{started:x}"), pid,
    };
    let mut cfg = AgentConfig::new(build, m.sites);
    cfg.allow_breakpoints = std::env::var("ATTO_DEBUG_BREAK").is_ok_and(|v| v == "1");
    cfg.token = std::env::var("ATTO_DEBUG_TOKEN").ok().filter(|t| !t.is_empty());
    cfg.sources = vec![SourceFile { file: m.file, sha256: m.source_sha256 }];
    Ok(Agent::new(cfg))
}

fn listen(agent: &Arc<Agent>, spec: &str) -> std::io::Result<String> {
    let endpoint = if spec == "auto" { transport::Endpoint::Unix(discovery::own_socket()?) }
        else { transport::Endpoint::parse(spec).map_err(std::io::Error::other)? };
    // The program owns stdin and stdout.
    if endpoint == transport::Endpoint::Stdio { return Err(std::io::Error::other("stdio belongs to the program; use auto, unix: or tcp:")); }
    transport::serve(agent, &endpoint).map(|s| s.endpoint)
}

/// # Safety
/// `image` must be the compiler-emitted image, valid for the whole process.
#[no_mangle]
pub unsafe extern "C" fn __atto_dbg_start_v1(image: *const ImageV1) {
    let spec = std::env::var("ATTO_DEBUG").unwrap_or_default();
    if matches!(spec.trim(), "" | "off" | "0") || image.is_null() { return; }
    let image = &*image;
    if image.abi_version != 1 {
        eprintln!("atto debug: unsupported image version {}", image.abi_version);
        return;
    }
    let manifest = std::slice::from_raw_parts(image.manifest, image.manifest_len as usize);
    let armed = std::slice::from_raw_parts(image.armed, image.site_count as usize);
    // A debugger problem must never stop the program it was built into.
    let started = std::panic::catch_unwind(|| -> Result<String, String> {
        let agent = build_agent(manifest, image.site_count)?;
        agent.set_arm_mirror(move |site, on| if let Some(byte) = armed.get(site as usize) { byte.store(on as u8, Relaxed); });
        // Fire needs the agent before any debugger can arm a line.
        if AGENT.set(agent.clone()).is_err() { return Err("started twice".into()); }
        listen(&agent, spec.trim()).map_err(|e| e.to_string())
    });
    match started {
        Ok(Ok(endpoint)) => eprintln!("atto debug: listening on {endpoint} (pid {})", std::process::id()),
        Ok(Err(e)) => eprintln!("atto debug: not listening: {e}"),
        Err(_) => eprintln!("atto debug: not listening: internal error"),
    }
}

/// # Safety
/// `values` must hold `count` words and `frame` a valid frame list for this call.
#[no_mangle]
pub unsafe extern "C" fn __atto_dbg_fire_v1(site: u32, values: *const i64, count: u32, frame: *const FrameV1) {
    let Some(agent) = AGENT.get() else { return };
    let Some(decl) = agent.sites().get(site as usize) else { return };
    if decl.fields.len() != count as usize { return; }
    let words = if count == 0 { &[][..] } else { std::slice::from_raw_parts(values, count as usize) };
    let mut stack = Vec::with_capacity(8);
    // Steps compare depths, and the bottom frame names the actor: both need the whole list.
    let (mut at, mut depth, mut bottom) = (frame, 0, None);
    while !at.is_null() && depth < MAX_DEPTH {
        let f = &*at;
        if depth < MAX_FRAMES { stack.push((f.function_site, f.current_site)); }
        bottom = Some(f.function_site);
        depth += 1;
        at = f.previous;
    }
    // Unwinding must not cross into guest code.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let fields: Vec<Value<'_>> = decl.fields.iter().zip(words).map(|(f, w)| match f.ty {
            FieldTy::Bool => Value::Bool(*w != 0),
            _ => Value::Int(*w),
        }).collect();
        // `Counter.receive` at the bottom of the stack names the actor whose turn this is.
        let actor = bottom.and_then(|f| agent.sites().get(f as usize))
            .filter(|s| s.kind == atto_debug_proto::SiteKind::ActorReceive)
            .and_then(|s| s.symbol.split_once('.')).map(|(actor, _)| actor.to_string());
        agent.fire_in(site, &RequestCtx { actor, ..Default::default() }, &fields, &stack, depth);
    }));
}
