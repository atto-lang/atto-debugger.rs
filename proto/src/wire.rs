//! ADP wire format: 4-byte big-endian length + one JSON object per frame.
//! Every transport (TCP, Unix socket, stdio, reverse-connect) carries the same
//! frames, so the agent has exactly one request handler.

use crate::cohort::Cohort;
use crate::program::Tier;
use crate::semantic::{
    ActorHeapSnapshot, AllocationSnapshot, DebugAuthContext, DebugCapability,
    MutationDiagnostic, SemanticDebugError,
};
use crate::site::{SiteDecl, SiteKind, SiteSelector};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const MAX_FRAME: usize = 4 << 20;

/// Exact identity of the running executable and this process incarnation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuildIdentity {
    /// Compiler name + exact revision, e.g. `attoc-llvm@<sha>`.
    pub compiler: String,
    /// SHA-256 of the static site manifest (joins with AttoIndex/AttoCoverage).
    pub static_manifest_sha256: String,
    /// Code profile: `sealed-aot`, `hybrid`, `interpreter`, `js`.
    pub profile: String,
    /// Logical instance name (pod, host, region…).
    pub instance: String,
    /// Fresh per process start; distinguishes restarts of the same instance.
    pub boot_id: String,
    pub pid: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnDetach {
    /// Remove the patch when the debugger session ends (dead-man switch). Default.
    #[default]
    Revert,
    /// Keep until its TTL, e.g. a fleet-wide log statement during an incident.
    Keep,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Emit an event with all declared fields.
    Trace,
    /// Emit a rendered log line (a log statement added at runtime).
    Log { template: String, #[serde(default = "default_level")] level: String },
    /// Count matches only; no events.
    Count,
    /// Aggregate supervisor/actor boundary statistics; no per-event output.
    Boundary,
    /// Hold the thread that reached the site until a debugger resumes it or
    /// `hold_ms` passes. Refused unless the process was started to allow it.
    Break { #[serde(default = "hold")] hold_ms: u64 },
}

pub const MIN_HOLD_MS: u64 = 100;
pub const MAX_HOLD_MS: u64 = 300_000;
pub const DEFAULT_HOLD_MS: u64 = 30_000;
fn hold() -> u64 { DEFAULT_HOLD_MS }

fn default_level() -> String { "info".into() }

/// A runtime patch: which sites, what to do, for whom, for how long.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PatchSpec {
    /// Fleet operations set a shared id so every instance reports the same patch.
    #[serde(default)]
    pub id: Option<String>,
    pub sites: Vec<SiteSelector>,
    pub action: Action,
    /// Verified probe predicate, e.g. `attempt >= 3 && ctx.tenant == "acme"`.
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default = "all")]
    pub cohort: Cohort,
    /// Cohort hashing salt; fleets share it so a user is in/out everywhere.
    #[serde(default)]
    pub salt: u64,
    /// Keep 1 of every N matches.
    #[serde(default = "one")]
    pub sample_every: u32,
    #[serde(default = "rate")]
    pub rate_per_sec: u32,
    #[serde(default = "max_events")]
    pub max_events: u64,
    #[serde(default = "ttl")]
    pub ttl_secs: u64,
    #[serde(default)]
    pub on_detach: OnDetach,
}

fn all() -> Cohort { Cohort::All }
fn one() -> u32 { 1 }
fn rate() -> u32 { 200 }
fn max_events() -> u64 { 10_000 }
fn ttl() -> u64 { 300 }

pub const MAX_TTL_SECS: u64 = 24 * 3600;
pub const MAX_RATE_PER_SEC: u32 = 100_000;
pub const MAX_SITES_PER_PATCH: usize = 4096;

impl PatchSpec {
    pub fn new(sites: Vec<SiteSelector>, action: Action) -> Self {
        Self { id: None, sites, action, when: None, cohort: Cohort::All, salt: 0, sample_every: 1,
            rate_per_sec: rate(), max_events: max_events(), ttl_secs: ttl(), on_detach: OnDetach::Revert }
    }
    /// Bounds every patch must satisfy before the agent compiles it.
    pub fn validate(&self) -> Result<(), String> {
        if self.sites.is_empty() { return Err("patch selects no sites".into()); }
        if self.sites.len() > 64 { return Err("too many site selectors".into()); }
        if self.sample_every == 0 { return Err("sample_every must be >= 1".into()); }
        if self.rate_per_sec == 0 || self.rate_per_sec > MAX_RATE_PER_SEC { return Err("rate_per_sec out of range".into()); }
        if self.ttl_secs == 0 || self.ttl_secs > MAX_TTL_SECS { return Err(format!("ttl_secs must be 1..={MAX_TTL_SECS}")); }
        if let Action::Break { hold_ms } = self.action {
            if !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&hold_ms) { return Err(format!("hold must be {MIN_HOLD_MS}..={MAX_HOLD_MS} ms")); }
            // A kept breakpoint would pause traffic with no debugger to resume it.
            if self.on_detach == OnDetach::Keep { return Err("a breakpoint cannot outlive its debugger session".into()); }
        }
        if let Some(id) = &self.id {
            if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
                return Err("patch id must be 1-64 chars of [A-Za-z0-9-_.]".into());
            }
        }
        self.cohort.validate()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    Hello { version: u32, client: String, #[serde(default)] token: Option<String>, #[serde(default)] session_secs: u64,
        /// Watch without taking the single controlling session.
        #[serde(default)] observer: bool },
    /// Name the tool behind this connection, e.g. the AI client an MCP server serves.
    Identify { client: String },
    Info,
    Sites { #[serde(default)] filter: Option<SiteSelector>, #[serde(default = "site_limit")] limit: usize },
    Apply { patch: PatchSpec },
    /// `None` removes every patch.
    Remove { #[serde(default)] patch_id: Option<String> },
    Patches,
    /// The runtime "flip a boolean" switch for the compiled probe tier.
    SetJit {
        enabled: bool,
        /// Promote a patch after this many evaluations (0 = immediately).
        #[serde(default)] threshold: Option<u64>,
    },
    Poll { #[serde(default)] after_seq: u64, #[serde(default = "poll_max")] max: usize, #[serde(default)] wait_ms: u64 },
    Tree,
    Boundaries,
    /// Negotiate backend debugging capabilities (Core Semantic vs Physical/Linear Memory).
    Capabilities,
    /// Read-only inspection of an actor's heap, strictly gated by `auth`.
    InspectActorHeap { auth: DebugAuthContext, actor_id: u64 },
    /// Read-only inspection of a single allocation with ownership/provenance metadata.
    InspectAllocation {
        auth: DebugAuthContext,
        allocation_id: u64,
        #[serde(default)]
        include_physical: bool,
    },
    /// Explain why mutation is rejected at a given program counter using static borrow metadata.
    ExplainMutationRejection {
        auth: DebugAuthContext,
        allocation_id: u64,
        site_pc: u64,
    },
    /// Threads held at a breakpoint. Waits up to `wait_ms` for a stop whose id is above `after_id`.
    Stops { #[serde(default)] after_id: u64, #[serde(default)] wait_ms: u64 },
    /// `None` resumes every held thread.
    Resume { #[serde(default)] stop_id: Option<u64> },
    /// Run one held thread to its next statement and wait for it to stop there.
    Step { stop_id: u64, mode: StepMode, #[serde(default)] wait_ms: u64 },
    /// Evaluate a verified read-only expression against a held thread's variables.
    Evaluate { stop_id: u64, expression: String },
    Ping,
    Detach,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepMode { Into, Over, Out }

impl StepMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s { "into" => Some(Self::Into), "over" => Some(Self::Over), "out" => Some(Self::Out), _ => None }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StackFrame { pub symbol: String, pub file: String, pub line: u32 }

/// One held thread. Values are copies taken when it stopped.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stop {
    pub id: u64,
    /// The breakpoint's patch id, or `step`.
    pub patch: String,
    pub site: u32,
    pub symbol: String,
    pub file: String,
    pub line: u32,
    pub thread: String,
    pub fields: serde_json::Map<String, serde_json::Value>,
    pub ctx: serde_json::Map<String, serde_json::Value>,
    /// Innermost first.
    pub stack: Vec<StackFrame>,
    pub unix_ms: u64,
    /// The thread resumes by itself after this long.
    pub resumes_in_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttachedClient { pub client: String, pub controls: bool, pub since_unix_ms: u64 }

/// A source file named by the site table, with the digest it was compiled from.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SourceFile { pub file: String, pub sha256: String }

fn site_limit() -> usize { 200 }
fn poll_max() -> usize { 500 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub id: u64,
    #[serde(flatten)]
    pub body: T,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JitState {
    pub enabled: bool,
    pub threshold: u64,
    pub compiled_patches: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchState { Active, Exhausted, Expired, Removed }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchStatus {
    pub id: String,
    pub action: Action,
    pub when: Option<String>,
    pub cohort: Cohort,
    pub sites: Vec<u32>,
    pub state: PatchState,
    pub tier: Tier,
    pub evaluated: u64,
    pub matched: u64,
    pub emitted: u64,
    pub outside_cohort: u64,
    pub sampled_out: u64,
    pub rate_limited: u64,
    /// Hits that ran on because this breakpoint already held a thread.
    #[serde(default)]
    pub passed_while_held: u64,
    pub expires_in_ms: u64,
    pub on_detach: OnDetach,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub unix_ms: u64,
    pub patch: String,
    pub site: u32,
    pub kind: SiteKind,
    pub symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub fields: serde_json::Map<String, serde_json::Value>,
    pub ctx: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ActorInfo {
    pub id: u64,
    pub actor_type: String,
    pub supervisor: String,
    pub incarnation: u32,
    pub restarts: u32,
    pub alive: bool,
    #[serde(default)]
    pub last_exit: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BoundaryEdge {
    pub from_supervisor: String,
    pub to_supervisor: String,
    pub from_actor_type: String,
    pub to_actor_type: String,
    pub messages: u64,
    pub last_unix_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RestartStat {
    pub supervisor: String,
    pub actor_type: String,
    pub restarts: u64,
    pub escalations: u64,
    /// Restarts within the trailing storm window.
    pub recent: u64,
    pub last_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BoundaryReport {
    pub monitoring: bool,
    /// Boundary observations skipped because the aggregator was contended.
    #[serde(default)]
    pub lost_observations: u64,
    pub edges: Vec<BoundaryEdge>,
    pub restarts: Vec<RestartStat>,
    /// Human-readable findings, e.g. restart storms.
    pub findings: Vec<String>,
    pub storm_window_secs: u64,
    pub storm_threshold: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Hello { version: u32, build: BuildIdentity, session: String, session_expires_ms: u64 },
    Info { build: BuildIdentity, jit: JitState, sites: usize, armed_sites: usize, patches: usize, events_dropped: u64,
        /// The operator started this process with breakpoints allowed.
        #[serde(default)] breakpoints_allowed: bool,
        #[serde(default)] held_threads: usize,
        #[serde(default)] clients: Vec<AttachedClient> },
    Sites { sites: Vec<SiteDecl>, total: usize, #[serde(default)] sources: Vec<SourceFile> },
    Applied { patch_id: String, sites: Vec<u32>, tier: Tier, replaced: bool },
    Removed { removed: Vec<String> },
    Patches { patches: Vec<PatchStatus> },
    Jit { state: JitState, promoted: Vec<String> },
    Events { events: Vec<Event>, next_seq: u64, dropped: u64 },
    Tree { actors: Vec<ActorInfo> },
    Boundaries { report: BoundaryReport },
    Capabilities { capabilities: Vec<DebugCapability> },
    ActorHeap { snapshot: ActorHeapSnapshot },
    Allocation { snapshot: AllocationSnapshot },
    MutationDiagnostic { diagnostic: MutationDiagnostic },
    SemanticError { error: SemanticDebugError },
    Identified,
    Stops { stops: Vec<Stop> },
    Resumed { resumed: Vec<u64> },
    /// `None`: the thread did not reach another statement in time.
    Stepped { stop: Option<Stop> },
    Evaluated { value: serde_json::Value },
    Pong { session_expires_ms: u64 },
    Detached { reverted: Vec<String> },
    Error { message: String },
}

pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME { return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large")); }
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

/// Returns `Ok(None)` on clean EOF before a frame starts.
pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    // Only EOF before the first header byte is a clean disconnect.
    // A truncated length prefix is a malformed frame, never clean EOF.
    loop {
        match r.read(&mut len[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut len[1..])?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME { return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large")); }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_round_trip_and_reject_oversize() {
        let mut buf = Vec::new();
        let req = Envelope { id: 9, body: Request::Apply { patch: PatchSpec::new(vec![SiteSelector::Kind(SiteKind::ActorSend)], Action::Trace) } };
        write_frame(&mut buf, &req).unwrap();
        let back: Envelope<Request> = read_frame(&mut buf.as_slice()).unwrap().unwrap();
        assert_eq!(back.id, 9);
        assert!(matches!(back.body, Request::Apply { .. }));
        let mut huge = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
        huge.extend([0u8; 8]);
        assert!(read_frame::<_, Envelope<Request>>(&mut huge.as_slice()).is_err());
        assert!(read_frame::<_, Envelope<Request>>(&mut [].as_slice()).unwrap().is_none());
    }
    #[test]
    fn every_nonempty_truncated_frame_is_an_error() {
        let mut buf = Vec::new();
        let req = Envelope { id: 7, body: Request::Ping };
        write_frame(&mut buf, &req).unwrap();
        assert!(read_frame::<_, Envelope<Request>>(&mut &buf[..0]).unwrap().is_none());
        for n in 1..buf.len() {
            assert_eq!(read_frame::<_, Envelope<Request>>(&mut &buf[..n]).unwrap_err().kind(),
                       io::ErrorKind::UnexpectedEof, "prefix {n}");
        }
        assert_eq!(read_frame::<_, Envelope<Request>>(&mut buf.as_slice()).unwrap().unwrap().id, 7);
    }
    #[test]
    fn patch_bounds() {
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(1)], Action::Count);
        assert!(p.validate().is_ok());
        p.ttl_secs = MAX_TTL_SECS + 1;
        assert!(p.validate().is_err());
        p.ttl_secs = 10;
        p.id = Some("bad id!".into());
        assert!(p.validate().is_err());
    }
}
