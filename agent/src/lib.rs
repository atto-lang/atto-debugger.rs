//! In-process debug agent that an Atto runtime embeds.
//!
//! The compiler emits a fixed probe-site table and, at each site, a guard:
//!
//! ```ignore
//! if agent.armed(SITE) { agent.fire(SITE, &ctx, &[attempt.into(), msg.into()]) }
//! ```
//!
//! `armed` is one relaxed byte load; when no debugger has armed the site the
//! executable runs its sealed AOT code unchanged. A debugger attaches over
//! TCP, a Unix socket, stdio or a reverse connection, arms sites by applying
//! *patches* (trace / runtime log statement / count / boundary monitor), and
//! can flip the `jit` switch so hot patch predicates are lowered from the
//! verified bytecode interpreter to the compiled closure tier.
//!
//! Guarantees on the probe path: no guest-state writes, no blocking (every
//! lock is `try_*`; contention is counted as loss), bounded work per site
//! (verified programs, capped patches per site), explicit loss accounting.
#![forbid(unsafe_code)]

#[cfg(unix)]
pub mod discovery;
pub mod pause;
pub mod semantic;
pub mod transport;

pub use atto_debug_proto as proto;
pub use atto_debugger::activation::Capability;

use atto_debug_proto::program::{Env, Program, Template, Tier, Value};
use atto_debug_proto::{
    Action, ActorInfo, AttachedClient, BoundaryEdge, BoundaryReport, BuildIdentity, Cohort, DebugCapability, Event,
    JitState, OnDetach, PatchSpec, PatchState, PatchStatus, Reply, Request, RequestCtx, RestartStat,
    SemanticDebugError, SiteDecl, SiteKind, SourceFile, ADP_VERSION,
};
use pause::{client_name, observer_may, MAX_WAIT_MS};
use atto_debugger::activation::{Controller, Generation, SessionId, MAX_SESSION_DURATION};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_PATCHES: usize = 64;
pub const MAX_PATCHES_PER_SITE: usize = 8;

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub build: BuildIdentity,
    pub sites: Vec<SiteDecl>,
    /// `Stripped` executables refuse every listener (the debug-off build).
    pub capability: Capability,
    /// Required for any non-loopback listener; checked in constant time.
    pub token: Option<String>,
    pub ring_capacity: usize,
    pub storm_window: Duration,
    pub storm_threshold: u64,
    /// Off unless the operator asks: a breakpoint holds a guest thread.
    pub allow_breakpoints: bool,
    /// Digest of each source file the site table names, for clients that show source.
    pub sources: Vec<SourceFile>,
}

impl AgentConfig {
    pub fn new(build: BuildIdentity, sites: Vec<SiteDecl>) -> Self {
        Self { build, sites, capability: Capability::Dynamic, token: None, ring_capacity: 8192,
            storm_window: Duration::from_secs(10), storm_threshold: 5,
            allow_breakpoints: false, sources: Vec::new() }
    }
}

struct SiteProg {
    pred: Option<Program>,
    jit: OnceLock<atto_debug_proto::program::Compiled>,
    template: Option<Template>,
}

struct PatchRt {
    id: String,
    spec: PatchSpec,
    /// Sorted by ordinal.
    progs: Vec<(u32, SiteProg)>,
    expires: Instant,
    state: AtomicU8,
    evaluated: AtomicU64,
    matched: AtomicU64,
    emitted: AtomicU64,
    outside_cohort: AtomicU64,
    sampled_out: AtomicU64,
    rate_limited: AtomicU64,
    rate_window: AtomicU64,
    rate_count: AtomicU32,
    /// A breakpoint holds one thread at a time; the rest of the traffic runs on.
    holding: AtomicBool,
    passed_while_held: AtomicU64,
}

const ACTIVE: u8 = 0;
const EXHAUSTED: u8 = 1;
const EXPIRED: u8 = 2;
const REMOVED: u8 = 3;
/// Room for a site list in one reply, below the 4 MiB frame limit.
const MAX_SITES_BYTES: usize = 3 << 20;

impl PatchRt {
    fn tier(&self, jit_on: bool) -> Tier {
        let has_pred = self.progs.iter().any(|(_, p)| p.pred.is_some());
        if !has_pred { return Tier::NoPredicate; }
        if jit_on && self.progs.iter().all(|(_, p)| p.pred.is_none() || p.jit.get().is_some()) { Tier::Compiled } else { Tier::Interpreted }
    }
    fn state(&self) -> PatchState {
        match self.state.load(Relaxed) { ACTIVE => PatchState::Active, EXHAUSTED => PatchState::Exhausted, EXPIRED => PatchState::Expired, _ => PatchState::Removed }
    }
    fn promote(&self) -> bool {
        let mut any = false;
        for (_, p) in &self.progs {
            if let Some(pred) = &p.pred {
                if p.jit.get().is_none() { let _ = p.jit.set(pred.compile_tier()); any = true; }
            }
        }
        any
    }
    fn status(&self, now: Instant, jit_on: bool) -> PatchStatus {
        PatchStatus {
            id: self.id.clone(), action: self.spec.action.clone(), when: self.spec.when.clone(), cohort: self.spec.cohort.clone(),
            sites: self.progs.iter().map(|(o, _)| *o).collect(), state: self.state(), tier: self.tier(jit_on),
            evaluated: self.evaluated.load(Relaxed), matched: self.matched.load(Relaxed), emitted: self.emitted.load(Relaxed),
            outside_cohort: self.outside_cohort.load(Relaxed), sampled_out: self.sampled_out.load(Relaxed),
            rate_limited: self.rate_limited.load(Relaxed), passed_while_held: self.passed_while_held.load(Relaxed),
            expires_in_ms: self.expires.saturating_duration_since(now).as_millis() as u64, on_detach: self.spec.on_detach,
        }
    }
}

/// (restarts, escalations, recent restart instants, last reason)
type RestartAcc = (u64, u64, VecDeque<Instant>, Option<String>);
type SitePatches = RwLock<Arc<[Arc<PatchRt>]>>;

#[derive(Default)]
struct Boundary {
    monitoring: bool,
    actors: BTreeMap<u64, ActorInfo>,
    /// (from_supervisor, to_supervisor, from_type, to_type) -> (messages, last_unix_ms)
    edges: HashMap<(String, String, String, String), (u64, u64)>,
    restarts: HashMap<(String, String), RestartAcc>,
    findings: VecDeque<(String, u64)>,
}

struct SessionSlot { id: SessionId, name: String }

type TreeProvider = Box<dyn Fn() -> Vec<ActorInfo> + Send + Sync>;
type ArmMirror = Box<dyn Fn(u32, bool) + Send + Sync>;

pub struct Agent {
    cfg: AgentConfig,
    armed: Box<[AtomicU8]>,
    site_patches: Box<[SitePatches]>,
    patches: Mutex<BTreeMap<String, Arc<PatchRt>>>,
    jit_enabled: AtomicBool,
    jit_threshold: AtomicU64,
    ring: Mutex<VecDeque<Event>>,
    ring_cv: Condvar,
    next_seq: AtomicU64,
    dropped: AtomicU64,
    boundary: Mutex<Boundary>,
    controller: Mutex<Controller>,
    generation: Mutex<Option<Generation>>,
    session: Mutex<Option<SessionSlot>>,
    session_serial: AtomicU64,
    patch_serial: AtomicU64,
    tree_provider: OnceLock<TreeProvider>,
    semantic_adapter: OnceLock<Arc<dyn semantic::SemanticDebugAdapter>>,
    shutdown: AtomicBool,
    needs_rearm: AtomicBool,
    boundary_lost: AtomicU64,
    arm_mirror: OnceLock<ArmMirror>,
    /// Serializes writers of the armed bytes: `rearm` and a starting step.
    arming: Mutex<()>,
    pause: pause::Pauser,
    clients: Mutex<BTreeMap<String, AttachedClient>>,
}

fn unix_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }

fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0xff);
    }
    diff == 0
}

impl Agent {
    pub fn new(cfg: AgentConfig) -> Arc<Self> {
        let n = cfg.sites.iter().map(|s| s.ordinal as usize + 1).max().unwrap_or(0);
        let empty: Arc<[Arc<PatchRt>]> = Arc::from(Vec::new());
        let agent = Arc::new(Self {
            armed: (0..n).map(|_| AtomicU8::new(0)).collect(),
            site_patches: (0..n).map(|_| RwLock::new(empty.clone())).collect(),
            patches: Mutex::new(BTreeMap::new()),
            jit_enabled: AtomicBool::new(false),
            jit_threshold: AtomicU64::new(1000),
            ring: Mutex::new(VecDeque::with_capacity(cfg.ring_capacity.min(1 << 16))),
            ring_cv: Condvar::new(),
            next_seq: AtomicU64::new(1),
            dropped: AtomicU64::new(0),
            boundary: Mutex::new(Boundary::default()),
            controller: Mutex::new(Controller::new(cfg.capability)),
            generation: Mutex::new(None),
            session: Mutex::new(None),
            session_serial: AtomicU64::new(0),
            patch_serial: AtomicU64::new(0),
            tree_provider: OnceLock::new(),
            semantic_adapter: OnceLock::new(),
            shutdown: AtomicBool::new(false),
            needs_rearm: AtomicBool::new(false),
            boundary_lost: AtomicU64::new(0),
            arm_mirror: OnceLock::new(),
            arming: Mutex::new(()),
            pause: pause::Pauser::default(),
            clients: Mutex::new(BTreeMap::new()),
            cfg,
        });
        let weak = Arc::downgrade(&agent);
        std::thread::Builder::new().name("atto-debug-sweeper".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(100));
            match weak.upgrade() {
                Some(a) if !a.shutdown.load(Relaxed) => a.sweep(),
                _ => return,
            }
        }).expect("spawn sweeper");
        agent
    }

    pub fn build(&self) -> &BuildIdentity { &self.cfg.build }
    pub fn sites(&self) -> &[SiteDecl] { &self.cfg.sites }
    pub(crate) fn token(&self) -> Option<&str> { self.cfg.token.as_deref() }

    /// Optional: let `tree` queries walk the runtime's real supervisor table
    /// (called on the debugger's thread, never on a probe path).
    pub fn set_tree_provider(&self, f: impl Fn() -> Vec<ActorInfo> + Send + Sync + 'static) {
        let _ = self.tree_provider.set(Box::new(f));
    }

    /// A compiled program keeps its own armed bytes. This copies every change to them.
    pub fn set_arm_mirror(&self, f: impl Fn(u32, bool) + Send + Sync + 'static) {
        let _ = self.arm_mirror.set(Box::new(f));
    }

    fn set_armed(&self, site: usize, on: bool) {
        self.armed[site].store(on as u8, Relaxed);
        if let Some(mirror) = self.arm_mirror.get() { mirror(site as u32, on); }
    }

    /// Register a backend semantic debug adapter. Automatically wrapped in
    /// `GuardedSemanticAdapter` so TenantVM isolation and capability checks
    /// are enforced on every request.
    pub fn set_semantic_adapter<A: semantic::SemanticDebugAdapter + 'static>(&self, adapter: A) {
        let guarded: Arc<dyn semantic::SemanticDebugAdapter> =
            Arc::new(semantic::GuardedSemanticAdapter::new(adapter));
        let _ = self.semantic_adapter.set(guarded);
    }

    // ------------------------------------------------------------ probe path

    /// The compiler-emitted guard. One relaxed load; false for unknown sites.
    #[inline(always)]
    pub fn armed(&self, site: u32) -> bool {
        match self.armed.get(site as usize) { Some(a) => a.load(Relaxed) != 0, None => false }
    }

    /// Run every patch attached to `site`. Call only behind `armed`.
    pub fn fire(&self, site: u32, ctx: &RequestCtx, fields: &[Value<'_>]) { self.fire_in(site, ctx, fields, &[], 0) }

    /// `fire` with the guest call stack, innermost first, as (function, current) sites.
    /// `depth` counts every frame, also those that `stack` leaves out.
    /// May hold the calling thread when a breakpoint matches or its step ends here.
    pub fn fire_in(&self, site: u32, ctx: &RequestCtx, fields: &[Value<'_>], stack: &[(u32, u32)], depth: usize) {
        let Some(slot) = self.site_patches.get(site as usize) else { return };
        // Never block a guest worker on a debugger write.
        let list = match slot.try_read() { Ok(l) => l.clone(), Err(_) => { self.dropped.fetch_add(1, Relaxed); return } };
        let Some(decl) = self.cfg.sites.iter().find(|s| s.ordinal == site) else { return };
        let mut hit = None;
        for p in list.iter() {
            if self.run_patch(p, decl, ctx, fields) { hit.get_or_insert(p); }
        }
        if hit.is_some() || self.pause.stepping() { self.maybe_hold(hit, decl, ctx, fields, (stack, depth)); }
    }

    /// True when a breakpoint matched.
    fn run_patch(&self, p: &PatchRt, site: &SiteDecl, ctx: &RequestCtx, fields: &[Value<'_>]) -> bool {
        if p.state.load(Relaxed) != ACTIVE { return false; }
        let Ok(i) = p.progs.binary_search_by_key(&site.ordinal, |(o, _)| *o) else { return false };
        let prog = &p.progs[i].1;
        p.evaluated.fetch_add(1, Relaxed);
        if !p.spec.cohort.contains(ctx, p.spec.salt) { p.outside_cohort.fetch_add(1, Relaxed); return false; }
        let env = Env { fields, ctx };
        if let Some(pred) = &prog.pred {
            let hit = match (self.jit_enabled.load(Relaxed), prog.jit.get()) {
                (true, Some(c)) => c.eval(&env).truthy(),
                _ => pred.eval_interpreted(&env).truthy(),
            };
            if !hit { return false; }
        }
        let m = p.matched.fetch_add(1, Relaxed) + 1;
        if p.spec.sample_every > 1 && m % p.spec.sample_every as u64 != 0 { p.sampled_out.fetch_add(1, Relaxed); return false; }
        match &p.spec.action {
            Action::Count => return false,
            Action::Boundary => { self.observe_boundary(site, ctx, fields); return false; }
            Action::Trace | Action::Log { .. } | Action::Break { .. } => {}
        }
        if matches!(p.spec.action, Action::Break { .. }) && p.holding.load(Relaxed) { p.passed_while_held.fetch_add(1, Relaxed); return false; }
        let sec = unix_ms() / 1000;
        if p.rate_window.swap(sec, Relaxed) != sec { p.rate_count.store(0, Relaxed); }
        if p.rate_count.fetch_add(1, Relaxed) >= p.spec.rate_per_sec { p.rate_limited.fetch_add(1, Relaxed); return false; }
        if p.emitted.fetch_add(1, Relaxed) >= p.spec.max_events {
            p.emitted.fetch_sub(1, Relaxed);
            if p.state.compare_exchange(ACTIVE, EXHAUSTED, Relaxed, Relaxed).is_ok() { self.rearm_async(); }
            return false;
        }
        if matches!(p.spec.action, Action::Break { .. }) { return true; }
        let (message, level) = match (&p.spec.action, &prog.template) {
            (Action::Log { level, .. }, Some(t)) => (Some(t.render(&env)), Some(level.clone())),
            _ => (None, None),
        };
        let mut fmap = serde_json::Map::new();
        for (f, v) in site.fields.iter().zip(fields) { fmap.insert(f.name.clone(), v.to_json()); }
        self.push(Event {
            seq: 0, unix_ms: unix_ms(), patch: p.id.clone(), site: site.ordinal, kind: site.kind,
            symbol: site.symbol.clone(), message, level, fields: fmap, ctx: ctx_json(ctx),
        });
        false
    }

    fn push(&self, mut e: Event) {
        let Some(mut ring) = try_lock_spin(&self.ring) else { self.dropped.fetch_add(1, Relaxed); return };
        e.seq = self.next_seq.fetch_add(1, Relaxed);
        if ring.len() >= self.cfg.ring_capacity.max(1) {
            ring.pop_front();
            self.dropped.fetch_add(1, Relaxed);
        }
        ring.push_back(e);
        drop(ring);
        self.ring_cv.notify_all();
    }

    fn observe_boundary(&self, site: &SiteDecl, ctx: &RequestCtx, fields: &[Value<'_>]) {
        let get = |name: &str| site.field_index(name).and_then(|(i, _)| fields.get(i).copied());
        let s = |name: &str| match get(name) { Some(Value::Str(x)) => Some(x.to_string()), _ => None };
        let n = |name: &str| match get(name) { Some(Value::Int(x)) => Some(x as u64), _ => None };
        let Some(mut b) = try_lock_spin(&self.boundary) else { self.boundary_lost.fetch_add(1, Relaxed); return };
        let here_sup = ctx.supervisor.clone().unwrap_or_default();
        let here_type = ctx.actor.clone().unwrap_or_default();
        match site.kind {
            SiteKind::ActorSpawn => {
                if let Some(id) = n("actor_id") {
                    let entry = b.actors.entry(id).or_default();
                    entry.id = id;
                    entry.actor_type = s("actor_type").unwrap_or_default();
                    entry.supervisor = s("supervisor").unwrap_or_else(|| here_sup.clone());
                    entry.alive = true;
                }
            }
            SiteKind::ActorExit => {
                if let Some(a) = n("actor_id").and_then(|id| b.actors.get_mut(&id)) {
                    a.alive = false;
                    a.last_exit = s("reason");
                }
            }
            SiteKind::SupervisorRestart => {
                let sup = s("supervisor").unwrap_or_else(|| here_sup.clone());
                let ty = s("actor_type").unwrap_or_default();
                if let Some(a) = n("actor_id").and_then(|id| b.actors.get_mut(&id)) {
                    a.restarts += 1; a.incarnation += 1; a.alive = true;
                }
                let reason = s("reason");
                let window = self.cfg.storm_window;
                let now = Instant::now();
                let e = b.restarts.entry((sup.clone(), ty.clone())).or_insert((0, 0, VecDeque::new(), None));
                e.0 += 1;
                e.2.push_back(now);
                while e.2.front().is_some_and(|t| now.duration_since(*t) > window) { e.2.pop_front(); }
                while e.2.len() > 256 { e.2.pop_front(); }
                e.3 = reason;
                let recent = e.2.len() as u64;
                if recent == self.cfg.storm_threshold {
                    let msg = format!("restart storm: {ty} under {sup} restarted {recent}x within {}s", window.as_secs());
                    push_finding(&mut b, msg);
                }
            }
            SiteKind::SupervisorEscalate => {
                let sup = s("supervisor").unwrap_or_else(|| here_sup.clone());
                let ty = s("actor_type").unwrap_or_default();
                b.restarts.entry((sup.clone(), ty.clone())).or_insert((0, 0, VecDeque::new(), None)).1 += 1;
                let reason = s("reason").unwrap_or_else(|| "unknown".into());
                push_finding(&mut b, format!("escalation: {sup} gave up on {ty}: {reason}"));
            }
            SiteKind::ActorSend | SiteKind::BoundaryCross | SiteKind::ActorReceive => {
                let to_sup = s("to_supervisor").unwrap_or_default();
                let to_type = s("to_actor_type").unwrap_or_default();
                // Only messages that leave the sender's supervisor domain are boundary edges.
                if !to_sup.is_empty() && to_sup != here_sup {
                    let e = b.edges.entry((here_sup, to_sup, here_type, to_type)).or_insert((0, 0));
                    e.0 += 1;
                    e.1 = unix_ms();
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ control

    /// Begin listening lifecycle (called by transports once bound).
    pub(crate) fn enable(&self) -> Result<(), String> {
        let mut c = self.controller.lock().unwrap();
        let g = match c.begin_enable().map_err(|e| format!("debugger unavailable: {e:?}"))? {
            atto_debugger::activation::Enable::Started(g) => { c.startup_complete(g).map_err(|e| format!("{e:?}"))?; g }
            atto_debugger::activation::Enable::AlreadyActive(g) => g,
        };
        *self.generation.lock().unwrap() = Some(g);
        Ok(())
    }

    /// True when the executable was built without debugger capability.
    pub fn is_stripped(&self) -> bool { self.cfg.capability == Capability::Stripped }

    /// Handle one request on behalf of connection `conn_session` (the
    /// session this connection opened, if any).
    pub fn handle(&self, req: Request, conn_session: &mut Option<String>) -> Reply {
        let err = |m: String| Reply::Error { message: m };
        if let Request::Hello { version, client, token, session_secs, observer } = req {
            if version != ADP_VERSION { return err(format!("protocol version {version} unsupported (agent speaks {ADP_VERSION})")); }
            if let Some(expected) = self.token() {
                if expected.is_empty() || !token.as_deref().is_some_and(|t| ct_eq(t, expected)) { return err("authentication failed".into()); }
            }
            // A second session would hide the first one from the detach at the end of this connection.
            if conn_session.as_ref().is_some_and(|mine| self.clients.lock().unwrap().contains_key(mine)) {
                return err("this connection already has a session; detach first".into());
            }
            if observer {
                return match self.open_observer(client) {
                    Ok(name) => { *conn_session = Some(name.clone()); Reply::Hello { version: ADP_VERSION, build: self.cfg.build.clone(), session: name, session_expires_ms: 0 } }
                    Err(e) => err(e),
                };
            }
            let secs = if session_secs == 0 { 120 } else { session_secs };
            return match self.open_session(Duration::from_secs(secs)) {
                Ok((name, expires)) => { self.note_client(&name, client, true); *conn_session = Some(name.clone()); Reply::Hello { version: ADP_VERSION, build: self.cfg.build.clone(), session: name, session_expires_ms: expires } }
                Err(e) => err(e),
            };
        }
        // Every other request requires this connection's session to be current.
        let current = match (conn_session.as_deref(), &*self.session.lock().unwrap()) {
            (Some(mine), Some(slot)) if slot.name == mine => self.controller.lock().unwrap().session_is_current(slot.id),
            _ => false,
        };
        let observer = !current && conn_session.as_deref().is_some_and(|mine| self.is_observer(mine));
        if observer && !observer_may(&req) { return err("this connection only observes; the controlling debugger must make changes".into()); }
        if !current && !observer { return err("no current debugger session (send hello first, or the session expired)".into()); }
        let now = Instant::now();
        match req {
            Request::Hello { .. } => unreachable!(),
            Request::Info => Reply::Info {
                build: self.cfg.build.clone(), jit: self.jit_state(), sites: self.cfg.sites.len(),
                armed_sites: self.armed.iter().filter(|a| a.load(Relaxed) != 0).count(),
                patches: self.patches.lock().unwrap().len(), events_dropped: self.dropped.load(Relaxed),
                breakpoints_allowed: self.cfg.allow_breakpoints, held_threads: self.pause.held(),
                clients: self.clients.lock().unwrap().values().cloned().collect(),
            },
            Request::Sites { filter, limit } => {
                let matching: Vec<&SiteDecl> = self.cfg.sites.iter().filter(|s| filter.as_ref().is_none_or(|f| f.matches(s))).collect();
                // A reply over the frame limit would end the connection, and with it every breakpoint.
                let mut left = MAX_SITES_BYTES;
                let fits = |s: &&SiteDecl| {
                    let size = serde_json::to_string(s).map_or(usize::MAX, |t| t.len());
                    let fits = size <= left;
                    left = left.saturating_sub(size);
                    fits
                };
                Reply::Sites { total: matching.len(), sites: matching.iter().copied().take(limit.min(5000)).take_while(fits).cloned().collect(), sources: self.cfg.sources.clone() }
            }
            Request::Apply { patch } => match self.apply(patch) {
                Ok(r) => r,
                Err(e) => err(e),
            },
            Request::Remove { patch_id } => Reply::Removed { removed: self.remove(patch_id.as_deref()) },
            Request::Patches => Reply::Patches { patches: self.patches.lock().unwrap().values().map(|p| p.status(now, self.jit_enabled.load(Relaxed))).collect() },
            Request::SetJit { enabled, threshold } => {
                if let Some(t) = threshold { self.jit_threshold.store(t, Relaxed); }
                self.jit_enabled.store(enabled, Relaxed);
                let mut promoted = Vec::new();
                if enabled && self.jit_threshold.load(Relaxed) == 0 {
                    for p in self.patches.lock().unwrap().values() { if p.promote() { promoted.push(p.id.clone()); } }
                }
                Reply::Jit { state: self.jit_state(), promoted }
            }
            Request::Poll { after_seq, max, wait_ms } => self.poll(after_seq, max.min(5000), Duration::from_millis(wait_ms.min(5000))),
            Request::Tree => {
                let actors = match self.tree_provider.get() {
                    Some(f) => f(),
                    None => self.boundary.lock().unwrap().actors.values().cloned().collect(),
                };
                Reply::Tree { actors }
            }
            Request::Boundaries => Reply::Boundaries { report: self.boundary_report() },
            Request::Capabilities => {
                let capabilities = match self.semantic_adapter.get() {
                    Some(a) => a.capabilities().to_vec(),
                    None => Vec::new(),
                };
                Reply::Capabilities { capabilities }
            }
            Request::InspectActorHeap { auth, actor_id } => match self.semantic_adapter.get() {
                Some(a) => match a.inspect_actor_heap(&auth, actor_id) {
                    Ok(snapshot) => Reply::ActorHeap { snapshot },
                    Err(error) => Reply::SemanticError { error },
                },
                None => Reply::SemanticError {
                    error: SemanticDebugError::UnsupportedCapability {
                        capability: DebugCapability::CoreSemanticInspection,
                        message: "no semantic debug adapter registered on this runtime".into(),
                    },
                },
            },
            Request::InspectAllocation { auth, allocation_id, include_physical } => match self.semantic_adapter.get() {
                Some(a) => match a.inspect_allocation(&auth, allocation_id, include_physical) {
                    Ok(snapshot) => Reply::Allocation { snapshot },
                    Err(error) => Reply::SemanticError { error },
                },
                None => Reply::SemanticError {
                    error: SemanticDebugError::UnsupportedCapability {
                        capability: DebugCapability::CoreSemanticInspection,
                        message: "no semantic debug adapter registered on this runtime".into(),
                    },
                },
            },
            Request::ExplainMutationRejection { auth, allocation_id, site_pc } => match self.semantic_adapter.get() {
                Some(a) => match a.explain_mutation_rejection(&auth, allocation_id, site_pc) {
                    Ok(diagnostic) => Reply::MutationDiagnostic { diagnostic },
                    Err(error) => Reply::SemanticError { error },
                },
                None => Reply::SemanticError {
                    error: SemanticDebugError::UnsupportedCapability {
                        capability: DebugCapability::StaticOwnershipMetadata,
                        message: "no semantic debug adapter registered on this runtime".into(),
                    },
                },
            },
            Request::Identify { client } => {
                if let Some(c) = conn_session.as_ref().and_then(|s| self.clients.lock().unwrap().get_mut(s).map(|c| { c.client = client_name(&client); })) { c }
                Reply::Identified
            }
            Request::Stops { after_id, wait_ms } => Reply::Stops { stops: self.pause.stops(after_id, Duration::from_millis(wait_ms.min(MAX_WAIT_MS))) },
            Request::Resume { stop_id } => {
                let resumed = self.pause.resume(stop_id);
                match stop_id { Some(id) if resumed.is_empty() => err(format!("no held thread with stop id {id}")), _ => Reply::Resumed { resumed } }
            }
            Request::Step { stop_id, mode, wait_ms } => match self.pause.step(stop_id, mode, Duration::from_millis(wait_ms.min(MAX_WAIT_MS))) {
                Ok(stop) => Reply::Stepped { stop },
                Err(e) => err(e),
            },
            Request::Evaluate { stop_id, expression } => match self.evaluate(stop_id, &expression) {
                Ok(value) => Reply::Evaluated { value },
                Err(e) => err(e),
            },
            Request::Ping if observer => Reply::Pong { session_expires_ms: 0 },
            Request::Ping => match self.renew_session(conn_session) {
                Ok(expires) => Reply::Pong { session_expires_ms: expires },
                Err(e) => err(e),
            },
            Request::Detach => {
                let reverted = self.close_session(conn_session);
                Reply::Detached { reverted }
            }
        }
    }

    fn open_session(&self, d: Duration) -> Result<(String, u64), String> {
        let d = d.min(MAX_SESSION_DURATION);
        let g = self.generation.lock().unwrap().ok_or("agent is not listening")?;
        // The sweeper may not have seen yet that the last lease ran out.
        self.close_lapsed_session();
        let mut slot = self.session.lock().unwrap();
        let mut c = self.controller.lock().unwrap();
        if slot.is_some() { return Err("another debugger session is attached to this instance".into()); }
        let id = c.record_authorized_session(g, d).map_err(|e| format!("cannot open session: {e:?}"))?;
        let name = format!("s{}-{}", self.session_serial.fetch_add(1, Relaxed) + 1, self.cfg.build.boot_id);
        *slot = Some(SessionSlot { id, name: name.clone() });
        Ok((name, d.as_millis() as u64))
    }

    /// Heartbeat: re-issue the session lease without reverting session-scoped patches.
    fn renew_session(&self, conn_session: &mut Option<String>) -> Result<u64, String> {
        let g = self.generation.lock().unwrap().ok_or("agent is not listening")?;
        let mut slot = self.session.lock().unwrap();
        let mut c = self.controller.lock().unwrap();
        let s = slot.as_mut().ok_or("no session")?;
        c.detach(s.id);
        let id = c.record_authorized_session(g, MAX_SESSION_DURATION.min(Duration::from_secs(120))).map_err(|e| format!("{e:?}"))?;
        s.id = id;
        *conn_session = Some(s.name.clone());
        Ok(120_000)
    }

    /// Detach (explicit, connection closed, or lease expired): revert
    /// session-scoped patches; `Keep` patches live until their TTL.
    pub(crate) fn close_session(&self, conn_session: &mut Option<String>) -> Vec<String> {
        let Some(mine) = conn_session.take() else { return Vec::new() };
        self.clients.lock().unwrap().remove(&mine);
        let mut slot = self.session.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.name == mine) {
            let s = slot.take().unwrap();
            self.controller.lock().unwrap().detach(s.id);
            // `slot` stays locked to the end: the next debugger may attach only when nothing
            // of this session is left, or it would see old stops and lose its own breakpoints.
            let reverted = self.revert_session_patches();
            // Dead-man switch: no debugger, no held thread. A live step keeps
            // every site armed, so steps end before the sites are rebuilt.
            self.pause.release_all();
            self.rearm();
            return reverted;
        }
        Vec::new()
    }

    /// Detach a session whose lease ran out. True when there was one.
    fn close_lapsed_session(&self) -> bool {
        let lapsed = {
            let slot = self.session.lock().unwrap();
            slot.as_ref().filter(|s| !self.controller.lock().unwrap().session_is_current(s.id)).map(|s| s.name.clone())
        };
        let found = lapsed.is_some();
        self.close_session(&mut { lapsed });
        found
    }

    fn revert_session_patches(&self) -> Vec<String> {
        let mut map = self.patches.lock().unwrap();
        let ids: Vec<String> = map.values().filter(|p| p.spec.on_detach == OnDetach::Revert).map(|p| p.id.clone()).collect();
        for id in &ids { if let Some(p) = map.remove(id) { p.state.store(REMOVED, Relaxed); } }
        ids
    }

    fn apply(&self, spec: PatchSpec) -> Result<Reply, String> {
        spec.validate()?;
        if matches!(spec.action, Action::Break { .. }) && !self.cfg.allow_breakpoints {
            return Err("this process was not started with breakpoints allowed (set ATTO_DEBUG_BREAK=1 when it starts); trace and log work without it".into());
        }
        let chosen = self.select_sites(&spec)?;
        let mut progs = Vec::new();
        for site in &self.cfg.sites {
            if !chosen.contains(&site.ordinal) { continue; }
            let pred = spec.when.as_deref().map(|w| Program::predicate(w, site).map_err(|e| format!("site #{} {}: {e}", site.ordinal, site.symbol))).transpose()?;
            let template = match &spec.action {
                Action::Log { template, .. } => Some(Template::compile(template, site).map_err(|e| format!("site #{} {}: {e}", site.ordinal, site.symbol))?),
                _ => None,
            };
            progs.push((site.ordinal, SiteProg { pred, jit: OnceLock::new(), template }));
            if progs.len() > atto_debug_proto::wire::MAX_SITES_PER_PATCH { return Err("patch selects too many sites".into()); }
        }
        if progs.is_empty() { return Err("patch selects no sites in this build".into()); }
        progs.sort_by_key(|(o, _)| *o);
        let id = spec.id.clone().unwrap_or_else(|| format!("p{}", self.patch_serial.fetch_add(1, Relaxed) + 1));
        let rt = Arc::new(PatchRt {
            id: id.clone(), expires: Instant::now() + Duration::from_secs(spec.ttl_secs), progs,
            state: AtomicU8::new(ACTIVE), evaluated: AtomicU64::new(0), matched: AtomicU64::new(0), emitted: AtomicU64::new(0),
            outside_cohort: AtomicU64::new(0), sampled_out: AtomicU64::new(0), rate_limited: AtomicU64::new(0),
            rate_window: AtomicU64::new(0), rate_count: AtomicU32::new(0),
            holding: AtomicBool::new(false), passed_while_held: AtomicU64::new(0), spec,
        });
        if self.jit_enabled.load(Relaxed) && self.jit_threshold.load(Relaxed) == 0 { rt.promote(); }
        let sites: Vec<u32> = rt.progs.iter().map(|(o, _)| *o).collect();
        // Per-site fan-out bound keeps worst-case probe cost fixed.
        {
            let mut map = self.patches.lock().unwrap();
            let replaced = map.contains_key(&id);
            if !replaced && map.len() >= MAX_PATCHES { return Err(format!("instance already has {MAX_PATCHES} patches")); }
            for o in &sites {
                let n = map.values().filter(|p| p.id != id && p.progs.iter().any(|(x, _)| x == o)).count();
                if n >= MAX_PATCHES_PER_SITE { return Err(format!("site #{o} already has {MAX_PATCHES_PER_SITE} patches")); }
            }
            if matches!(rt.spec.action, Action::Boundary) { self.boundary.lock().unwrap().monitoring = true; }
            let tier = rt.tier(self.jit_enabled.load(Relaxed));
            if let Some(old) = map.insert(id.clone(), rt) {
                old.state.store(REMOVED, Relaxed);
                // Still under the table's lock, so no thread can be held by the new one yet.
                self.pause.release_patches(std::slice::from_ref(&id));
            }
            drop(map);
            self.rearm();
            Ok(Reply::Applied { patch_id: id, sites, tier, replaced })
        }
    }

    fn remove(&self, id: Option<&str>) -> Vec<String> {
        let mut map = self.patches.lock().unwrap();
        let ids: Vec<String> = match id { Some(i) => map.keys().filter(|k| *k == i).cloned().collect(), None => map.keys().cloned().collect() };
        for i in &ids { if let Some(p) = map.remove(i) { p.state.store(REMOVED, Relaxed); } }
        drop(map);
        self.rearm();
        self.pause.release_patches(&ids);
        ids
    }

    /// Rebuild per-site patch lists and armed bytes from the patch table.
    fn rearm(&self) {
        // Taken before the table is read: a slower caller must not write an older table.
        let _arming = self.arming.lock().unwrap();
        let map = self.patches.lock().unwrap();
        let mut per: Vec<Vec<Arc<PatchRt>>> = vec![Vec::new(); self.armed.len()];
        let mut boundary = false;
        for p in map.values() {
            if p.state.load(Relaxed) != ACTIVE { continue; }
            boundary |= matches!(p.spec.action, Action::Boundary);
            for (o, _) in &p.progs { if let Some(v) = per.get_mut(*o as usize) { v.push(p.clone()); } }
        }
        drop(map);
        self.boundary.lock().unwrap().monitoring = boundary;
        // A stepping thread needs every site until it stops.
        let stepping = self.pause.stepping();
        for (i, v) in per.into_iter().enumerate() {
            let on = stepping || !v.is_empty();
            // Disarm before swapping out, arm after swapping in.
            if !on { self.set_armed(i, false); }
            *self.site_patches[i].write().unwrap() = Arc::from(v);
            if on { self.set_armed(i, true); }
        }
    }

    fn rearm_async(&self) {
        // Called from a probe path: defer the (locking) rebuild to the sweeper.
        self.needs_rearm.store(true, Relaxed);
    }

    fn sweep(&self) {
        let now = Instant::now();
        let mut changed = self.needs_rearm.swap(false, Relaxed) | self.pause.expire_steps(now);
        {
            let mut map = self.patches.lock().unwrap();
            let expired: Vec<String> = map.values().filter(|p| now >= p.expires).map(|p| p.id.clone()).collect();
            for id in &expired { if let Some(p) = map.remove(id) { p.state.store(EXPIRED, Relaxed); changed = true; } }
            if !expired.is_empty() { self.pause.release_patches(&expired); }
            if self.jit_enabled.load(Relaxed) {
                let t = self.jit_threshold.load(Relaxed);
                for p in map.values() { if p.evaluated.load(Relaxed) >= t { p.promote(); } }
            }
        }
        // Dead-man switch: a debugger that stops renewing its lease loses its session patches.
        if self.close_lapsed_session() { changed = false; } // it rearmed
        if changed { self.rearm(); }
    }

    fn jit_state(&self) -> JitState {
        JitState {
            enabled: self.jit_enabled.load(Relaxed), threshold: self.jit_threshold.load(Relaxed),
            compiled_patches: self.patches.lock().unwrap().values().filter(|p| p.tier(true) == Tier::Compiled).count(),
        }
    }

    fn poll(&self, after: u64, max: usize, wait: Duration) -> Reply {
        let deadline = Instant::now() + wait;
        let mut ring = self.ring.lock().unwrap();
        loop {
            let ready = ring.back().is_some_and(|e| e.seq > after);
            let now = Instant::now();
            if ready || now >= deadline { break; }
            ring = self.ring_cv.wait_timeout(ring, deadline - now).unwrap().0;
        }
        let events: Vec<Event> = ring.iter().filter(|e| e.seq > after).take(max).cloned().collect();
        let next_seq = events.last().map_or(after, |e| e.seq);
        Reply::Events { events, next_seq, dropped: self.dropped.load(Relaxed) }
    }

    fn boundary_report(&self) -> BoundaryReport {
        let b = self.boundary.lock().unwrap();
        let mut edges: Vec<BoundaryEdge> = b.edges.iter().map(|((fs, ts, ft, tt), (n, last))| BoundaryEdge {
            from_supervisor: fs.clone(), to_supervisor: ts.clone(), from_actor_type: ft.clone(), to_actor_type: tt.clone(), messages: *n, last_unix_ms: *last,
        }).collect();
        edges.sort_by_key(|e| std::cmp::Reverse(e.messages));
        let now = Instant::now();
        let mut restarts: Vec<RestartStat> = b.restarts.iter().map(|((sup, ty), (n, esc, recent, reason))| RestartStat {
            supervisor: sup.clone(), actor_type: ty.clone(), restarts: *n, escalations: *esc,
            recent: recent.iter().filter(|t| now.duration_since(**t) <= self.cfg.storm_window).count() as u64, last_reason: reason.clone(),
        }).collect();
        restarts.sort_by_key(|r| std::cmp::Reverse(r.restarts));
        BoundaryReport { monitoring: b.monitoring, lost_observations: self.boundary_lost.load(Relaxed), edges, restarts, findings: b.findings.iter().map(|(m, n)| if *n > 1 { format!("{m} (x{n})") } else { m.clone() }).collect(),
            storm_window_secs: self.cfg.storm_window.as_secs(), storm_threshold: self.cfg.storm_threshold }
    }

    /// Stop background work (tests / orderly shutdown).
    pub fn shutdown(&self) { self.shutdown.store(true, Relaxed); self.pause.release_all(); }
}

/// Bounded spin, then give up: a probe never parks a guest worker.
fn try_lock_spin<T>(m: &Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
    for i in 0..128 {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => return Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => if i < 64 { std::hint::spin_loop() } else { std::thread::yield_now() },
        }
    }
    None
}

fn push_finding(b: &mut Boundary, msg: String) {
    if let Some(pos) = b.findings.iter().position(|(m, _)| *m == msg) {
        let (m, n) = b.findings.remove(pos).unwrap();
        b.findings.push_back((m, n + 1));
        return;
    }
    b.findings.push_back((msg, 1));
    while b.findings.len() > 64 { b.findings.pop_front(); }
}

fn ctx_json(ctx: &RequestCtx) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    let mut put = |k: &str, v: &Option<String>| { if let Some(v) = v { m.insert(k.into(), v.clone().into()); } };
    put("user", &ctx.user);
    put("tenant", &ctx.tenant);
    put("request", &ctx.request);
    put("actor", &ctx.actor);
    put("supervisor", &ctx.supervisor);
    if let Some(id) = ctx.actor_id { m.insert("actor_id".into(), id.into()); }
    m
}

/// Compiler-facing guard macro: `probe!(agent, SITE, &ctx, [a, b, c])`.
#[macro_export]
macro_rules! probe {
    ($agent:expr, $site:expr, $ctx:expr, [$($v:expr),* $(,)?]) => {
        if $agent.armed($site) {
            $agent.fire($site, $ctx, &[$($crate::proto::Value::from($v)),*]);
        }
    };
}

/// Unused-cohort helper re-exported for runtimes that gate their own work.
pub fn in_cohort(c: &Cohort, ctx: &RequestCtx, salt: u64) -> bool { c.contains(ctx, salt) }

#[cfg(test)]
mod tests {
    use super::*;
    use atto_debug_proto::{FieldDecl, FieldTy, SiteSelector};

    fn sites() -> Vec<SiteDecl> {
        let f = |n: &str, ty| FieldDecl { name: n.into(), ty };
        vec![
            SiteDecl { ordinal: 0, semantic_id: "a".into(), kind: SiteKind::FnEntry, symbol: "Svc.call".into(), file: "svc.atto".into(), line: 1,
                fields: vec![f("attempt", FieldTy::Int), f("msg", FieldTy::Str)] },
            SiteDecl { ordinal: 1, semantic_id: "b".into(), kind: SiteKind::ActorSend, symbol: "Svc.send".into(), file: "svc.atto".into(), line: 2,
                fields: vec![f("to_supervisor", FieldTy::Str), f("to_actor_type", FieldTy::Str)] },
            SiteDecl { ordinal: 2, semantic_id: "c".into(), kind: SiteKind::SupervisorRestart, symbol: "Sup.restart".into(), file: "sup.atto".into(), line: 3,
                fields: vec![f("actor_type", FieldTy::Str), f("reason", FieldTy::Str)] },
        ]
    }

    fn agent(capability: Capability) -> Arc<Agent> {
        let mut cfg = AgentConfig::new(BuildIdentity { instance: "t".into(), boot_id: "b".into(), ..Default::default() }, sites());
        cfg.capability = capability;
        cfg.ring_capacity = 64;
        cfg.storm_threshold = 3;
        let a = Agent::new(cfg);
        if capability == Capability::Dynamic { a.enable().unwrap(); }
        a
    }

    fn hello(a: &Agent, secs: u64) -> Option<String> {
        let mut s = None;
        match a.handle(Request::Hello { version: ADP_VERSION, client: "t".into(), token: None, session_secs: secs, observer: false }, &mut s) {
            Reply::Hello { .. } => s,
            r => panic!("{r:?}"),
        }
    }

    fn apply(a: &Agent, s: &mut Option<String>, p: PatchSpec) -> Reply { a.handle(Request::Apply { patch: p }, s) }

    fn ctx(user: &str) -> RequestCtx { RequestCtx { user: Some(user.into()), supervisor: Some("/root/a".into()), actor: Some("A".into()), ..Default::default() } }

    fn events(a: &Agent, s: &mut Option<String>) -> Vec<Event> {
        match a.handle(Request::Poll { after_seq: 0, max: 1000, wait_ms: 0 }, s) { Reply::Events { events, .. } => events, r => panic!("{r:?}") }
    }

    #[test]
    fn sites_arm_only_while_patched_and_predicates_filter() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        assert!(!a.armed(0) && !a.armed(99));
        let mut p = PatchSpec::new(vec![SiteSelector::Symbol("Svc.call".into())], Action::Trace);
        p.when = Some("attempt >= 2 && starts_with(msg, \"T\")".into());
        assert!(matches!(apply(&a, &mut s, p), Reply::Applied { .. }));
        assert!(a.armed(0) && !a.armed(1));
        for (n, m) in [(1, "Timeout"), (2, "Timeout"), (3, "Reset"), (4, "Throttle")] {
            a.fire(0, &ctx("u"), &[Value::Int(n), Value::Str(m)]);
        }
        let ev = events(&a, &mut s);
        assert_eq!(ev.iter().map(|e| e.fields["attempt"].as_i64().unwrap()).collect::<Vec<_>>(), vec![2, 4]);
        a.handle(Request::Remove { patch_id: None }, &mut s);
        assert!(!a.armed(0));
    }

    #[test]
    fn jit_switch_promotes_and_preserves_results() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count);
        p.when = Some("attempt > 5".into());
        apply(&a, &mut s, p);
        for i in 0..10 { a.fire(0, &ctx("u"), &[Value::Int(i), Value::Str("")]); }
        let Reply::Jit { promoted, state } = a.handle(Request::SetJit { enabled: true, threshold: Some(0) }, &mut s) else { panic!() };
        assert_eq!(promoted.len(), 1);
        assert_eq!(state.compiled_patches, 1);
        for i in 0..10 { a.fire(0, &ctx("u"), &[Value::Int(i), Value::Str("")]); }
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
        assert_eq!(patches[0].tier, Tier::Compiled);
        assert_eq!((patches[0].evaluated, patches[0].matched), (20, 8));
        a.handle(Request::SetJit { enabled: false, threshold: None }, &mut s);
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
        assert_eq!(patches[0].tier, Tier::Interpreted);
    }

    #[test]
    fn threshold_promotion_happens_off_the_probe_path() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        a.handle(Request::SetJit { enabled: true, threshold: Some(5) }, &mut s);
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count);
        p.when = Some("attempt == 1".into());
        apply(&a, &mut s, p);
        for _ in 0..5 { a.fire(0, &ctx("u"), &[Value::Int(1), Value::Str("")]); }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
            if patches[0].tier == Tier::Compiled { break; }
            assert!(Instant::now() < deadline, "sweeper never promoted the hot patch");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn cohort_rate_and_budget_limits() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Trace);
        p.cohort = Cohort::Users { ids: vec!["vip".into()] };
        p.max_events = 3;
        apply(&a, &mut s, p);
        for u in ["a", "vip", "b", "vip", "vip", "vip", "vip"] { a.fire(0, &ctx(u), &[Value::Int(0), Value::Str("")]); }
        let ev = events(&a, &mut s);
        assert_eq!(ev.len(), 3);
        assert!(ev.iter().all(|e| e.ctx["user"] == "vip"));
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
        assert_eq!(patches[0].state, PatchState::Exhausted);
        assert_eq!(patches[0].outside_cohort, 2);
        // Exhausted patches are disarmed by the sweeper.
        std::thread::sleep(Duration::from_millis(300));
        assert!(!a.armed(0));

        let mut r = PatchSpec::new(vec![SiteSelector::Ordinal(1)], Action::Trace);
        r.rate_per_sec = 5;
        apply(&a, &mut s, r);
        for _ in 0..50 { a.fire(1, &ctx("x"), &[Value::Str("/b"), Value::Str("B")]); }
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
        let rp = patches.iter().find(|p| p.sites == vec![1]).unwrap();
        // The 1s window may roll over once mid-loop.
        assert!(rp.emitted >= 5 && rp.emitted <= 10, "{}", rp.emitted);
        assert_eq!(rp.emitted + rp.rate_limited, 50);
    }

    #[test]
    fn ttl_expiry_and_lease_dead_man_switch() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 1);
        let mut keep = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count);
        keep.on_detach = OnDetach::Keep;
        keep.id = Some("keep".into());
        let mut revert = PatchSpec::new(vec![SiteSelector::Ordinal(1)], Action::Count);
        revert.id = Some("revert".into());
        let mut short = PatchSpec::new(vec![SiteSelector::Ordinal(2)], Action::Count);
        short.ttl_secs = 1;
        short.on_detach = OnDetach::Keep;
        apply(&a, &mut s, keep);
        apply(&a, &mut s, revert);
        apply(&a, &mut s, short);
        assert!(a.armed(0) && a.armed(1) && a.armed(2));
        // The debugger stops renewing: lease (1s) lapses, session-scoped patch reverts.
        std::thread::sleep(Duration::from_millis(1400));
        assert!(a.armed(0), "Keep patch must survive detach");
        assert!(!a.armed(1), "Revert patch must be removed when the lease lapses");
        assert!(!a.armed(2), "TTL expiry must disarm");
        // A new debugger can attach after the lapse and still sees the kept patch.
        let mut s2 = hello(&a, 60);
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s2) else { panic!() };
        assert_eq!(patches.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["keep"]);
        // The old connection's session is dead.
        assert!(matches!(a.handle(Request::Info, &mut s), Reply::Error { .. }));
    }

    #[test]
    fn ping_renews_without_reverting() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 1);
        apply(&a, &mut s, PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count));
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(500));
            assert!(matches!(a.handle(Request::Ping, &mut s), Reply::Pong { .. }));
        }
        assert!(a.armed(0));
        let Reply::Detached { reverted } = a.handle(Request::Detach, &mut s) else { panic!() };
        assert_eq!(reverted.len(), 1);
        assert!(!a.armed(0));
    }

    #[test]
    fn rejects_bad_patches_and_enforces_fanout_caps() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        let mut bad = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Log { template: "{secret}".into(), level: "info".into() });
        assert!(matches!(apply(&a, &mut s, bad.clone()), Reply::Error { .. }));
        bad.action = Action::Trace;
        bad.when = Some("msg > 1".into());
        assert!(matches!(apply(&a, &mut s, bad), Reply::Error { .. }));
        assert!(matches!(apply(&a, &mut s, PatchSpec::new(vec![SiteSelector::Symbol("Nope.*".into())], Action::Trace)), Reply::Error { .. }));
        assert!(!a.armed(0));
        for _ in 0..MAX_PATCHES_PER_SITE { assert!(matches!(apply(&a, &mut s, PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count)), Reply::Applied { .. })); }
        assert!(matches!(apply(&a, &mut s, PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count)), Reply::Error { .. }));
        // Re-applying an id replaces rather than stacking.
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(1)], Action::Count);
        p.id = Some("same".into());
        apply(&a, &mut s, p.clone());
        assert!(matches!(apply(&a, &mut s, p), Reply::Applied { replaced: true, .. }));
    }

    #[test]
    fn requests_need_a_session_and_tokens_are_checked() {
        let a = agent(Capability::Dynamic);
        let mut none = None;
        assert!(matches!(a.handle(Request::Info, &mut none), Reply::Error { .. }));
        assert!(matches!(a.handle(Request::Hello { version: 999, client: "x".into(), token: None, session_secs: 1, observer: false }, &mut none), Reply::Error { .. }));
        let mut cfg = AgentConfig::new(BuildIdentity::default(), sites());
        cfg.token = Some("s3cret".into());
        let t = Agent::new(cfg);
        t.enable().unwrap();
        let mut s = None;
        assert!(matches!(t.handle(Request::Hello { version: ADP_VERSION, client: "x".into(), token: Some("s3cre".into()), session_secs: 5, observer: false }, &mut s), Reply::Error { .. }));
        assert!(matches!(t.handle(Request::Hello { version: ADP_VERSION, client: "x".into(), token: Some("s3cret".into()), session_secs: 5, observer: false }, &mut s), Reply::Hello { .. }));
        assert!(ct_eq("abc", "abc") && !ct_eq("abc", "abd") && !ct_eq("abc", "ab") && !ct_eq("", "a"));
    }

    #[test]
    fn stripped_builds_refuse_every_listener() {
        let a = agent(Capability::Stripped);
        assert!(transport::serve(&a, &transport::Endpoint::Tcp("127.0.0.1:0".into())).is_err());
        assert!(a.enable().is_err());
        let mut s = None;
        assert!(matches!(a.handle(Request::Hello { version: ADP_VERSION, client: "x".into(), token: None, session_secs: 5, observer: false }, &mut s), Reply::Error { .. }));
    }

    #[test]
    fn boundary_monitor_finds_cross_supervisor_edges_and_storms() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(1), SiteSelector::Ordinal(2)], Action::Boundary);
        p.id = Some("boundary".into());
        apply(&a, &mut s, p);
        for _ in 0..4 { a.fire(1, &ctx("u"), &[Value::Str("/root/db"), Value::Str("Db")]); }
        a.fire(1, &ctx("u"), &[Value::Str("/root/a"), Value::Str("A2")]); // same domain: not a boundary edge
        for _ in 0..3 { a.fire(2, &ctx("u"), &[Value::Str("Db"), Value::Str("Reset")]); }
        let Reply::Boundaries { report } = a.handle(Request::Boundaries, &mut s) else { panic!() };
        assert!(report.monitoring);
        assert_eq!(report.edges.len(), 1);
        assert_eq!((report.edges[0].to_supervisor.as_str(), report.edges[0].messages), ("/root/db", 4));
        assert_eq!(report.restarts[0].restarts, 3);
        assert!(report.findings.iter().any(|f| f.contains("restart storm")));
        assert!(events(&a, &mut s).is_empty(), "boundary monitoring emits no per-event output");
    }

    /// Probes racing with patch churn: no panics, no lost accounting.
    #[test]
    fn concurrent_fire_and_patch_churn() {
        let a = agent(Capability::Dynamic);
        let mut s = hello(&a, 60);
        let stop = Arc::new(AtomicBool::new(false));
        let fired = Arc::new(AtomicU64::new(0));
        let workers: Vec<_> = (0..6).map(|w| {
            let (a, stop, fired) = (a.clone(), stop.clone(), fired.clone());
            std::thread::spawn(move || {
                let c = ctx(&format!("u{w}"));
                while !stop.load(Relaxed) {
                    if a.armed(0) { a.fire(0, &c, &[Value::Int(w), Value::Str("m")]); fired.fetch_add(1, Relaxed); }
                }
            })
        }).collect();
        // Optimized, all the changes below can end before the first worker has started.
        assert!(matches!(apply(&a, &mut s, PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count)), Reply::Applied { .. }));
        let end = Instant::now() + Duration::from_secs(30);
        while fired.load(Relaxed) == 0 { assert!(Instant::now() < end, "no worker fired"); std::thread::yield_now(); }
        for i in 0..300 {
            let mut p = PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Trace);
            p.when = Some(format!("attempt != {}", i % 6));
            p.rate_per_sec = 100_000;
            p.id = Some(format!("c{}", i % 4));
            assert!(matches!(apply(&a, &mut s, p), Reply::Applied { .. }));
            if i % 3 == 0 { a.handle(Request::SetJit { enabled: i % 2 == 0, threshold: Some(0) }, &mut s); }
            if i % 7 == 0 { a.handle(Request::Remove { patch_id: Some(format!("c{}", i % 4)) }, &mut s); }
        }
        stop.store(true, Relaxed);
        for w in workers { w.join().unwrap(); }
        let Reply::Patches { patches } = a.handle(Request::Patches, &mut s) else { panic!() };
        for p in patches { assert!(p.matched <= p.evaluated && p.emitted <= p.matched); }
    }
}
