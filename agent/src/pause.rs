//! Breakpoints, stepping and observer connections.
//!
//! The debugger runs on its own host threads, outside the guest scheduler. It
//! is the process's debugging actor: it owns the breakpoint table, takes its
//! mail from a socket, and no breakpoint can hold it.
//!
//! Limits that keep traffic moving: a breakpoint holds one thread at a time,
//! a process holds at most `MAX_HELD`, every hold has a deadline, and every
//! held thread resumes when the controlling debugger detaches or dies.

use crate::{ctx_json, unix_ms, Agent, PatchRt};
use atto_debug_proto::program::{Env, Program, Value};
use atto_debug_proto::{
    Action, AttachedClient, Event, PatchSpec, Request, RequestCtx, SiteDecl, SiteKind, SiteSelector, StackFrame, StepMode, Stop,
    DEFAULT_HOLD_MS,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const MAX_HELD: usize = 8;
pub const MAX_OBSERVERS: usize = 8;
pub(crate) const MAX_WAIT_MS: u64 = 20_000;
/// A step whose thread reaches no further statement is dropped after this long.
const STEP_LIFETIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
enum Command { Resume, Step(StepMode) }

struct Held {
    stop: Stop,
    ctx: RequestCtx,
    deadline: Instant,
    command: Option<Command>,
    /// Shared by every stop of one step chain, so `step` can find the next one.
    step_serial: u64,
}

struct StepToken { live: AtomicBool, mode: StepMode, depth: usize, until: Instant, serial: u64 }

#[derive(Default)]
struct State { held: BTreeMap<u64, Held>, next_id: u64, steps: Vec<Arc<StepToken>>, step_serial: u64 }

#[derive(Default)]
pub(crate) struct Pauser {
    state: Mutex<State>,
    changed: Condvar,
    steps: AtomicUsize,
}

thread_local! { static STEP: RefCell<Option<Arc<StepToken>>> = const { RefCell::new(None) }; }

impl Pauser {
    pub(crate) fn stepping(&self) -> bool { self.steps.load(SeqCst) != 0 }
    pub(crate) fn held(&self) -> usize { self.state.lock().unwrap().held.len() }

    pub(crate) fn stops(&self, after: u64, wait: Duration) -> Vec<Stop> {
        let deadline = Instant::now() + wait;
        let mut st = self.state.lock().unwrap();
        // A thread that was told to run on is no longer a stop, even before it has left.
        while !wait.is_zero() && !st.held.iter().any(|(id, h)| *id > after && h.command.is_none()) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { break; }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
        let now = Instant::now();
        st.held.values().filter(|h| h.command.is_none()).map(|h| h.view(now)).collect()
    }

    pub(crate) fn resume(&self, id: Option<u64>) -> Vec<u64> {
        let mut st = self.state.lock().unwrap();
        let ids: Vec<u64> = st.held.iter().filter(|(i, h)| id.is_none_or(|x| x == **i) && h.command.is_none()).map(|(i, _)| *i).collect();
        for i in &ids { st.held.get_mut(i).unwrap().command = Some(Command::Resume); }
        self.changed.notify_all();
        ids
    }

    /// Let go of every thread held by one of these patches.
    pub(crate) fn release_patches(&self, patches: &[String]) {
        let mut st = self.state.lock().unwrap();
        for h in st.held.values_mut().filter(|h| patches.contains(&h.stop.patch)) { h.command = Some(Command::Resume); }
        self.changed.notify_all();
    }

    /// The debugger is gone: resume every held thread and end every step.
    pub(crate) fn release_all(&self) {
        let mut st = self.state.lock().unwrap();
        for h in st.held.values_mut() { h.command = Some(Command::Resume); }
        for t in st.steps.clone() { self.end_step(&mut st, &t); }
        self.changed.notify_all();
    }

    pub(crate) fn step(&self, id: u64, mode: StepMode, wait: Duration) -> Result<Option<Stop>, String> {
        let deadline = Instant::now() + wait;
        let mut st = self.state.lock().unwrap();
        st.step_serial += 1;
        let serial = st.step_serial;
        let held = st.held.get_mut(&id).filter(|h| h.command.is_none()).ok_or_else(|| format!("no held thread with stop id {id}"))?;
        if held.stop.stack.is_empty() { return Err("this runtime reports no call stack, so it cannot step".into()); }
        held.command = Some(Command::Step(mode));
        held.step_serial = serial;
        self.changed.notify_all();
        loop {
            if let Some(h) = st.held.values().find(|h| h.step_serial == serial && h.command.is_none()) { return Ok(Some(h.view(Instant::now()))); }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { return Ok(None); }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
    }

    /// True when the last step ended and the sites can be disarmed.
    pub(crate) fn expire_steps(&self, now: Instant) -> bool {
        if !self.stepping() { return false; }
        let mut st = self.state.lock().unwrap();
        let expired: Vec<Arc<StepToken>> = st.steps.iter().filter(|t| now >= t.until).cloned().collect();
        for t in &expired { self.end_step(&mut st, t); }
        !expired.is_empty() && !self.stepping()
    }

    fn end_step(&self, st: &mut State, token: &Arc<StepToken>) {
        token.live.store(false, Relaxed);
        let before = st.steps.len();
        st.steps.retain(|t| !Arc::ptr_eq(t, token));
        if st.steps.len() != before { self.steps.fetch_sub(1, SeqCst); }
    }
}

impl Held {
    fn view(&self, now: Instant) -> Stop {
        Stop { resumes_in_ms: self.deadline.saturating_duration_since(now).as_millis() as u64, ..self.stop.clone() }
    }
}

/// What a connection that only watches may ask for. Resuming is included: it
/// lets a person release a thread that another debugger, or an AI agent, holds.
pub(crate) fn observer_may(req: &Request) -> bool {
    !matches!(req, Request::Apply { .. } | Request::Remove { .. } | Request::SetJit { .. } | Request::Step { .. }
        | Request::InspectActorHeap { .. } | Request::InspectAllocation { .. } | Request::ExplainMutationRejection { .. })
}

/// Client names come from outside: keep them short and printable.
pub(crate) fn client_name(raw: &str) -> String {
    let name: String = raw.chars().filter(|c| !c.is_control()).take(80).collect();
    if name.trim().is_empty() { "unnamed".into() } else { name }
}

impl Agent {
    pub(crate) fn note_client(&self, session: &str, client: String, controls: bool) {
        self.clients.lock().unwrap().insert(session.into(), AttachedClient { client: client_name(&client), controls, since_unix_ms: unix_ms() });
    }

    pub(crate) fn is_observer(&self, session: &str) -> bool {
        self.clients.lock().unwrap().get(session).is_some_and(|c| !c.controls)
    }

    pub(crate) fn open_observer(&self, client: String) -> Result<String, String> {
        if self.generation.lock().unwrap().is_none() { return Err("agent is not listening".into()); }
        if self.clients.lock().unwrap().values().filter(|c| !c.controls).count() >= MAX_OBSERVERS {
            return Err(format!("{MAX_OBSERVERS} observers are already attached"));
        }
        let name = format!("o{}-{}", self.session_serial.fetch_add(1, Relaxed) + 1, self.cfg.build.boot_id);
        self.note_client(&name, client, false);
        Ok(name)
    }

    /// The sites a patch applies to. A breakpoint on a line or function stops
    /// once, at its first statement; other actions cover every matching site.
    pub(crate) fn select_sites(&self, spec: &PatchSpec) -> Result<BTreeSet<u32>, String> {
        let once = matches!(spec.action, Action::Break { .. });
        let mut chosen = BTreeSet::new();
        for sel in &spec.sites {
            let mut hits: Vec<&SiteDecl> = self.cfg.sites.iter().filter(|s| sel.matches(s)).collect();
            if let (SiteSelector::Line { file, line }, true) = (sel, hits.is_empty()) { return Err(self.no_such_line(file, *line)); }
            if once && matches!(sel, SiteSelector::Line { .. } | SiteSelector::Symbol(_)) {
                if hits.iter().any(|s| s.kind == SiteKind::Statement) { hits.retain(|s| s.kind == SiteKind::Statement); }
                let mut seen = BTreeSet::new();
                hits.retain(|s| seen.insert((&s.symbol, &s.file)));
            }
            chosen.extend(hits.iter().map(|s| s.ordinal));
        }
        Ok(chosen)
    }

    fn no_such_line(&self, file: &str, line: u32) -> String {
        let lines: BTreeSet<u32> = self.cfg.sites.iter()
            .filter(|s| s.kind == SiteKind::Statement && atto_debug_proto::site::names_file(file, &s.file)).map(|s| s.line).collect();
        if lines.is_empty() { return format!("no file matching `{file}` in this build"); }
        let near: Vec<String> = [lines.range(..line).next_back(), lines.range(line..).next()].into_iter().flatten().map(|l| l.to_string()).collect();
        format!("{file}:{line} has no statement; the nearest lines are {}", near.join(" and "))
    }

    pub(crate) fn evaluate(&self, id: u64, expression: &str) -> Result<serde_json::Value, String> {
        let st = self.pause.state.lock().unwrap();
        let held = st.held.get(&id).filter(|h| h.command.is_none()).ok_or_else(|| format!("no held thread with stop id {id}"))?;
        let site = self.cfg.sites.iter().find(|s| s.ordinal == held.stop.site).ok_or("unknown site")?;
        let program = Program::compile(expression, site)?;
        let values: Vec<Value<'_>> = site.fields.iter().map(|f| match held.stop.fields.get(&f.name) {
            Some(serde_json::Value::Bool(b)) => Value::Bool(*b),
            Some(serde_json::Value::String(s)) => Value::Str(s),
            Some(v) => v.as_i64().map_or(Value::Nil, Value::Int),
            None => Value::Nil,
        }).collect();
        Ok(program.eval_interpreted(&Env { fields: &values, ctx: &held.ctx }).to_json())
    }

    /// On the guest thread, with its frames and their full count: hold it if a breakpoint matched or its step ends here.
    pub(crate) fn maybe_hold(&self, hit: Option<&Arc<PatchRt>>, site: &SiteDecl, ctx: &RequestCtx, fields: &[Value<'_>], (stack, depth): (&[(u32, u32)], usize)) {
        let step = STEP.with(|s| s.borrow().clone());
        let stepped = step.as_ref().filter(|t| {
            t.live.load(Relaxed) && site.kind == SiteKind::Statement && match t.mode {
                StepMode::Into => true,
                StepMode::Over => depth <= t.depth,
                StepMode::Out => depth < t.depth,
            }
        });
        if hit.is_none() && stepped.is_none() { return; }
        // Only an attached debugger may hold a thread.
        if self.session.lock().unwrap().is_none() { return; }
        // Exactly one thread wins a breakpoint; the others run on.
        let hit = hit.filter(|p| {
            let won = !p.holding.swap(true, SeqCst);
            if !won { p.passed_while_held.fetch_add(1, Relaxed); }
            won
        });
        if hit.is_none() && stepped.is_none() { return; }
        // Any stop ends this thread's step.
        let serial = step.as_ref().map_or(0, |t| t.serial);
        if let Some(t) = &step {
            self.pause.end_step(&mut self.pause.state.lock().unwrap(), t);
            STEP.with(|s| *s.borrow_mut() = None);
            self.rearm_async();
        }
        self.hold(hit, serial, site, ctx, fields, (stack, depth));
        if let Some(p) = hit { p.holding.store(false, SeqCst); }
    }

    fn hold(&self, hit: Option<&Arc<PatchRt>>, serial: u64, site: &SiteDecl, ctx: &RequestCtx, fields: &[Value<'_>], (stack, depth): (&[(u32, u32)], usize)) {
        let hold_ms = match hit.map(|p| &p.spec.action) { Some(Action::Break { hold_ms }) => *hold_ms, _ => DEFAULT_HOLD_MS };
        let patch = hit.map_or("step", |p| &p.id).to_string();
        let map: serde_json::Map<_, _> = site.fields.iter().zip(fields).map(|(f, v)| (f.name.clone(), v.to_json())).collect();
        let decl = |o: u32| self.cfg.sites.iter().find(|s| s.ordinal == o);
        let frames = stack.iter().enumerate().filter_map(|(i, (function, current))| {
            let at = if i == 0 { site } else { decl(*current)? };
            Some(StackFrame { symbol: decl(*function)?.symbol.clone(), file: at.file.clone(), line: at.line })
        }).collect();
        let thread = { let t = std::thread::current(); t.name().map_or_else(|| format!("{:?}", t.id()), str::to_string) };
        let deadline = Instant::now() + Duration::from_millis(hold_ms);
        let id = {
            let mut st = self.pause.state.lock().unwrap();
            if st.held.len() >= MAX_HELD { self.dropped.fetch_add(1, Relaxed); return; }
            st.next_id += 1;
            let id = st.next_id;
            let stop = Stop {
                id, patch: patch.clone(), site: site.ordinal, symbol: site.symbol.clone(), file: site.file.clone(), line: site.line,
                thread, fields: map.clone(), ctx: ctx_json(ctx), stack: frames, unix_ms: unix_ms(), resumes_in_ms: hold_ms,
            };
            st.held.insert(id, Held { stop, ctx: ctx.clone(), deadline, command: None, step_serial: serial });
            id
        };
        self.note_pause(&patch, site, ctx, map, format!("held at {}:{} (stop {id})", site.file, site.line));
        // The breakpoint or the debugger may have gone between the match and the insert.
        let gone = hit.is_some_and(|p| matches!(p.state.load(SeqCst), crate::REMOVED | crate::EXPIRED)) || self.session.lock().unwrap().is_none();
        let mut st = self.pause.state.lock().unwrap();
        self.pause.changed.notify_all();
        let why = loop {
            if gone || self.shutdown.load(Relaxed) { break "the breakpoint was removed"; }
            match st.held[&id].command { Some(Command::Resume) => break "resumed", Some(Command::Step(_)) => break "stepping", None => {} }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { break "the hold time ran out"; }
            st = self.pause.changed.wait_timeout(st, left).unwrap().0;
        };
        let held = st.held.remove(&id).unwrap();
        if let Some(Command::Step(mode)) = held.command {
            let token = Arc::new(StepToken { live: AtomicBool::new(true), mode, depth, until: Instant::now() + STEP_LIFETIME, serial: held.step_serial });
            STEP.with(|s| *s.borrow_mut() = Some(token.clone()));
            // In one go with leaving `held`, so a detach finds this thread in one of the two.
            st.steps.push(token);
            self.pause.steps.fetch_add(1, SeqCst);
            drop(st);
            let _arming = self.arming.lock().unwrap();
            if self.pause.stepping() { for i in 0..self.armed.len() { self.set_armed(i, true); } }
        } else {
            drop(st);
        }
        self.pause.changed.notify_all();
        self.note_pause(&patch, site, ctx, Default::default(), format!("running again (stop {id}): {why}"));
    }

    fn note_pause(&self, patch: &str, site: &SiteDecl, ctx: &RequestCtx, fields: serde_json::Map<String, serde_json::Value>, message: String) {
        self.push(Event {
            seq: 0, unix_ms: unix_ms(), patch: patch.into(), site: site.ordinal, kind: site.kind, symbol: site.symbol.clone(),
            message: Some(message), level: Some("break".into()), fields, ctx: ctx_json(ctx),
        });
    }
}
