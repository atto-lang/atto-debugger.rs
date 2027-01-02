//! Breakpoints against a pretend guest: threads that run the call and line
//! order of a compiled program through the agent's public entry points.

use atto_debug_agent::{pause, transport, Agent, AgentConfig};
use atto_debug_proto::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// shop.atto
//  1 total(int order) {
//  2     val int p = price(order);
//  3     return p;
//  6 price(int order) {
//  7     let int fee = 5;
//  8     return order + fee;
const TOTAL: u32 = 0;
const PRICE: u32 = 3;

fn sites() -> Vec<SiteDecl> {
    let site = |ordinal: u32, symbol: &str, line, fields: &[&str]| SiteDecl {
        ordinal, semantic_id: format!("{symbol}/{ordinal}"), kind: if ordinal == TOTAL || ordinal == PRICE { SiteKind::FnEntry } else { SiteKind::Statement },
        symbol: symbol.into(), file: "src/shop.atto".into(), line,
        fields: fields.iter().map(|n| FieldDecl { name: n.to_string(), ty: FieldTy::Int }).collect(),
    };
    let mut all = vec![
        site(0, "total", 1, &["order"]), site(1, "total", 2, &["order"]), site(2, "total", 3, &["order", "p"]),
        site(3, "price", 6, &["order"]), site(4, "price", 7, &["order"]), site(5, "price", 8, &["order", "fee"]),
    ];
    // Ten more functions of one line each.
    all.extend((0..10).map(|i| site(6 + i, &format!("extra_{i}"), 20 + i, &[])));
    all
}

fn order(a: &Agent, n: i64) -> i64 {
    let at = |site: u32, fields: &[i64], stack: &[(u32, u32)]| if a.armed(site) {
        let fields: Vec<Value<'_>> = fields.iter().map(|v| Value::Int(*v)).collect();
        a.fire_in(site, &RequestCtx { actor: Some("Lane".into()), ..Default::default() }, &fields, stack, stack.len());
    };
    at(0, &[n], &[(TOTAL, 0)]);
    at(1, &[n], &[(TOTAL, 1)]);
    at(3, &[n], &[(PRICE, 3), (TOTAL, 1)]);
    at(4, &[n], &[(PRICE, 4), (TOTAL, 1)]);
    at(5, &[n, 5], &[(PRICE, 5), (TOTAL, 1)]);
    at(2, &[n, n + 5], &[(TOTAL, 2)]);
    n + 5
}

struct Guest { stop: Arc<AtomicBool>, done: Arc<AtomicU64>, threads: Vec<JoinHandle<()>> }

impl Guest {
    fn start(a: &Arc<Agent>, threads: usize) -> Self {
        let (stop, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let threads = (0..threads).map(|t| {
            let (a, stop, done) = (a.clone(), stop.clone(), done.clone());
            std::thread::Builder::new().name(format!("lane-{t}")).spawn(move || {
                let mut n = t as i64;
                while !stop.load(SeqCst) {
                    assert_eq!(order(&a, n), n + 5);
                    done.fetch_add(1, SeqCst);
                    n += 10;
                    std::thread::sleep(Duration::from_micros(200));
                }
            }).unwrap()
        }).collect();
        Self { stop, done, threads }
    }

    fn keeps_running(&self) -> bool { let n = self.done.load(SeqCst); eventually(|| self.done.load(SeqCst) > n + 20) }

    /// Every thread ends, so none is still held.
    fn finish(self) {
        self.stop.store(true, SeqCst);
        assert!(eventually(|| self.threads.iter().all(|t| t.is_finished())), "a guest thread is stuck");
        for t in self.threads { t.join().unwrap(); }
    }
}

fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end { if f() { return true; } std::thread::sleep(Duration::from_millis(5)); }
    false
}

fn agent(allow: bool) -> Arc<Agent> {
    let mut cfg = AgentConfig::new(BuildIdentity { instance: "t".into(), boot_id: "b".into(), ..Default::default() }, sites());
    cfg.allow_breakpoints = allow;
    let a = Agent::new(cfg);
    // A listening agent accepts sessions; the tests talk to it directly.
    transport::serve(&a, &transport::Endpoint::parse("tcp:127.0.0.1:0").unwrap()).unwrap();
    a
}

struct Debugger { a: Arc<Agent>, session: Option<String> }

impl Debugger {
    fn open(a: &Arc<Agent>, secs: u64, observer: bool) -> Result<Self, String> {
        let mut session = None;
        match a.handle(Request::Hello { version: ADP_VERSION, client: "test".into(), token: None, session_secs: secs, observer }, &mut session) {
            Reply::Hello { .. } => Ok(Self { a: a.clone(), session }),
            Reply::Error { message } => Err(message),
            r => panic!("{r:?}"),
        }
    }
    fn attach(a: &Arc<Agent>) -> Self { Self::open(a, 60, false).unwrap() }
    fn watch(a: &Arc<Agent>) -> Self { Self::open(a, 60, true).unwrap() }
    fn ask(&mut self, r: Request) -> Reply { self.a.handle(r, &mut self.session) }
    fn error(&mut self, r: Request) -> String { match self.ask(r) { Reply::Error { message } => message, r => panic!("expected an error, got {r:?}") } }
    fn break_with(&mut self, sel: &str, hold_ms: u64, when: Option<&str>) -> Reply {
        let mut patch = PatchSpec::new(vec![SiteSelector::parse(sel).unwrap()], Action::Break { hold_ms });
        patch.id = Some(sel.replace(':', "-"));
        patch.when = when.map(Into::into);
        self.ask(Request::Apply { patch })
    }
    fn break_at(&mut self, sel: &str) -> Vec<u32> {
        match self.break_with(sel, 20_000, None) { Reply::Applied { sites, .. } => sites, r => panic!("{r:?}") }
    }
    fn stops(&mut self, after_id: u64, wait_ms: u64) -> Vec<Stop> {
        match self.ask(Request::Stops { after_id, wait_ms }) { Reply::Stops { stops } => stops, r => panic!("{r:?}") }
    }
    fn wait_stop(&mut self) -> Stop { self.stops(0, 10_000).into_iter().next().expect("a thread stops") }
    fn step(&mut self, stop_id: u64, mode: StepMode) -> Option<Stop> {
        match self.ask(Request::Step { stop_id, mode, wait_ms: 10_000 }) { Reply::Stepped { stop } => stop, r => panic!("{r:?}") }
    }
    fn resume(&mut self, stop_id: Option<u64>) -> Vec<u64> {
        match self.ask(Request::Resume { stop_id }) { Reply::Resumed { resumed } => resumed, r => panic!("{r:?}") }
    }
    fn remove_all(&mut self) { assert!(matches!(self.ask(Request::Remove { patch_id: None }), Reply::Removed { .. })); }
    fn held(&mut self) -> usize { match self.ask(Request::Info) { Reply::Info { held_threads, .. } => held_threads, r => panic!("{r:?}") } }
}

#[test]
fn breakpoints_need_the_operators_permission() {
    let a = agent(false);
    let mut d = Debugger::attach(&a);
    let Reply::Error { message } = d.break_with("shop.atto:7", 1_000, None) else { panic!() };
    assert!(message.contains("ATTO_DEBUG_BREAK"), "{message}");
    assert!(!a.armed(4));
    assert!(matches!(d.ask(Request::Apply { patch: PatchSpec::new(vec![SiteSelector::Ordinal(4)], Action::Trace) }), Reply::Applied { .. }), "tracing stays available");
}

#[test]
fn holds_one_thread_with_its_state_while_the_others_run() {
    let a = agent(true);
    let guest = Guest::start(&a, 4);
    let mut d = Debugger::attach(&a);
    assert_eq!(d.break_at("shop.atto:8"), [5]);
    let stop = d.wait_stop();
    assert_eq!((stop.symbol.as_str(), stop.line, stop.patch.as_str()), ("price", 8, "shop.atto-8"));
    assert_eq!(stop.fields["fee"], 5);
    assert!(stop.thread.starts_with("lane-") && stop.ctx["actor"] == "Lane", "{stop:?}");
    let stack: Vec<(&str, u32)> = stop.stack.iter().map(|f| (f.symbol.as_str(), f.line)).collect();
    assert_eq!(stack, [("price", 8), ("total", 2)]);
    assert!(stop.resumes_in_ms <= 20_000);

    assert!(guest.keeps_running());
    assert_eq!(d.held(), 1);
    let Reply::Patches { patches } = d.ask(Request::Patches) else { panic!() };
    assert!(patches[0].passed_while_held > 0);

    let order = stop.fields["order"].as_i64().unwrap();
    let eval = |d: &mut Debugger, e: &str| d.ask(Request::Evaluate { stop_id: stop.id, expression: e.into() });
    assert!(matches!(eval(&mut d, "order"), Reply::Evaluated { value } if value == order));
    assert!(matches!(eval(&mut d, "fee == 5 && ctx.actor == \"Lane\""), Reply::Evaluated { value } if value == true));
    assert!(matches!(eval(&mut d, "secret"), Reply::Error { .. }));

    d.remove_all();
    assert!(d.error(Request::Evaluate { stop_id: stop.id, expression: "fee".into() }).contains("no held thread"));
    guest.finish();
}

#[test]
fn stops_only_when_the_condition_is_true() {
    let a = agent(true);
    let guest = Guest::start(&a, 3);
    let mut d = Debugger::attach(&a);
    assert!(matches!(d.break_with("shop.atto:7", 20_000, Some("order > 300")), Reply::Applied { .. }));
    for _ in 0..5 {
        let stop = d.wait_stop();
        assert!(stop.fields["order"].as_i64().unwrap() > 300);
        assert_eq!(d.resume(Some(stop.id)), [stop.id]);
    }
    d.remove_all();
    guest.finish();
}

#[test]
fn steps_into_over_and_out_of_a_call() {
    let a = agent(true);
    let guest = Guest::start(&a, 2);
    let mut d = Debugger::attach(&a);
    d.break_at("shop.atto:2");
    let first = d.wait_stop();
    d.remove_all();
    // Removing the breakpoint let the thread go, so stop once more without it in the way.
    assert!(eventually(|| d.stops(0, 0).is_empty()));
    assert!(d.error(Request::Step { stop_id: first.id, mode: StepMode::Over, wait_ms: 0 }).contains("no held thread"));

    for (mode, expected) in [(StepMode::Into, ("price", 7)), (StepMode::Over, ("total", 3))] {
        d.break_at("shop.atto:2");
        let stop = d.wait_stop();
        let next = d.step(stop.id, mode).expect("the next statement");
        assert_eq!((next.symbol.as_str(), next.line), expected, "{mode:?}");
        assert_eq!((next.thread.as_str(), &next.fields["order"]), (stop.thread.as_str(), &stop.fields["order"]), "the same call");
        if mode == StepMode::Into {
            assert_eq!(d.step(next.id, StepMode::Over).unwrap().line, 8);
            let last = d.stops(0, 0).into_iter().find(|s| s.line == 8).unwrap();
            let out = d.step(last.id, StepMode::Out).unwrap();
            assert_eq!((out.symbol.as_str(), out.line), ("total", 3));
        }
        d.remove_all();
        d.resume(None);
        assert!(eventually(|| d.stops(0, 0).is_empty()));
    }
    // Stepping arms every line. Afterwards nothing stays armed.
    assert!(eventually(|| (0..16).all(|s| !a.armed(s))));
    guest.finish();
}

#[test]
fn a_thread_runs_on_when_its_hold_ends() {
    let a = agent(true);
    let guest = Guest::start(&a, 1);
    let mut d = Debugger::attach(&a);
    let Reply::Applied { .. } = d.break_with("shop.atto:7", 200, None) else { panic!() };
    let stop = d.wait_stop();
    // Nobody resumes it, and it stops again on a later order.
    assert!(!d.stops(stop.id, 10_000).is_empty());
    d.remove_all();
    guest.finish();
}

#[test]
fn every_way_a_debugger_can_leave_frees_the_thread() {
    type Leave = fn(Debugger);
    let ways: [(&str, Leave); 4] = [
        ("remove", |mut d| { d.remove_all(); std::mem::forget(d) }),
        ("detach", |mut d| { assert!(matches!(d.ask(Request::Detach), Reply::Detached { .. })) }),
        ("lost lease", |_d| {}),
        ("shutdown", |d| d.a.shutdown()),
    ];
    for (name, leave) in ways {
        let a = agent(true);
        let guest = Guest::start(&a, 1);
        let mut d = Debugger::open(&a, 1, false).unwrap();
        let Reply::Applied { .. } = d.break_with("shop.atto:7", 300_000, None) else { panic!() };
        d.wait_stop();
        leave(d);
        assert!(guest.keeps_running(), "{name}: the thread stayed held");
        guest.finish();
    }
}

#[test]
fn observers_watch_and_resume_but_change_nothing() {
    let a = agent(true);
    let guest = Guest::start(&a, 2);
    let mut w = Debugger::watch(&a);
    let mut d = Debugger::attach(&a);
    assert!(Debugger::open(&a, 60, false).is_err(), "one debugger controls");
    d.ask(Request::Identify { client: "ai agent\u{1b}[2J".into() });
    let Reply::Info { clients, .. } = w.ask(Request::Info) else { panic!() };
    let mut seen: Vec<(&str, bool)> = clients.iter().map(|c| (c.client.as_str(), c.controls)).collect();
    seen.sort_unstable();
    assert_eq!(seen, [("ai agent[2J", true), ("test", false)], "control characters are dropped");

    assert!(matches!(w.break_with("shop.atto:7", 1_000, None), Reply::Error { .. }));
    d.break_at("shop.atto:7");
    let stop = w.wait_stop();
    w.error(Request::Step { stop_id: stop.id, mode: StepMode::Over, wait_ms: 0 });
    w.error(Request::Remove { patch_id: None });
    assert_eq!(w.resume(Some(stop.id)), [stop.id]);

    // An observer that leaves takes nothing with it.
    assert!(matches!(w.ask(Request::Detach), Reply::Detached { .. }));
    assert!(a.armed(4));
    let many: Vec<_> = (0..pause::MAX_OBSERVERS).map(|_| Debugger::watch(&a)).collect();
    assert!(Debugger::open(&a, 60, true).is_err());
    drop(many);
    d.remove_all();
    guest.finish();
}

#[test]
fn holds_at_most_eight_threads() {
    let a = agent(true);
    let mut d = Debugger::attach(&a);
    d.break_at("kind:stmt");
    let threads: Vec<_> = (0..10).map(|i| { let a = a.clone(); std::thread::spawn(move || a.fire_in(6 + i, &RequestCtx::default(), &[], &[(6 + i, 6 + i)], 1)) }).collect();
    assert!(eventually(|| threads.iter().filter(|t| t.is_finished()).count() >= 9), "one breakpoint holds one thread");
    d.remove_all();
    for t in threads { t.join().unwrap(); }

    for i in 0..10 { d.break_at(&format!("shop.atto:{}", 20 + i)); }
    let threads: Vec<_> = (0..10).map(|i| { let a = a.clone(); std::thread::spawn(move || a.fire_in(6 + i, &RequestCtx::default(), &[], &[(6 + i, 6 + i)], 1)) }).collect();
    assert!(eventually(|| d.held() == pause::MAX_HELD && threads.iter().filter(|t| t.is_finished()).count() == 2));
    assert_eq!(d.resume(None).len(), pause::MAX_HELD);
    for t in threads { t.join().unwrap(); }
}

#[test]
fn a_line_without_a_statement_names_its_neighbours() {
    let a = agent(true);
    let mut d = Debugger::attach(&a);
    let error = |d: &mut Debugger, sel: &str| match d.break_with(sel, 1_000, None) { Reply::Error { message } => message, r => panic!("{r:?}") };
    assert!(error(&mut d, "shop.atto:5").ends_with("the nearest lines are 3 and 7"));
    assert!(error(&mut d, "cart.atto:5").contains("no file matching"));
    assert_eq!(d.break_at("fn:price"), [4], "a function stops at its first statement");
    assert!(a.armed(4) && !a.armed(3) && !a.armed(5));
}

#[test]
fn threads_never_stay_held_under_constant_change() {
    let a = agent(true);
    let guest = Guest::start(&a, 6);
    let end = Instant::now() + Duration::from_secs(2);
    let mut rounds = 0;
    while Instant::now() < end {
        let mut d = Debugger::attach(&a);
        d.break_at("shop.atto:7");
        d.break_at("shop.atto:3");
        if let Some(s) = d.stops(0, 200).first() {
            // The thread may be resumed by something else first; either answer is fine.
            d.ask(Request::Step { stop_id: s.id, mode: StepMode::Into, wait_ms: 5 });
        }
        match rounds % 3 { 0 => d.remove_all(), 1 => { d.resume(None); } _ => {} }
        assert!(matches!(d.ask(Request::Detach), Reply::Detached { .. }));
        rounds += 1;
    }
    assert!(rounds > 10, "{rounds}");
    assert!(guest.keeps_running());
    guest.finish();
}

fn nothing_armed(a: &Agent) -> bool { (0..16).all(|s| !a.armed(s)) }

#[test]
fn detaching_during_a_step_disarms_every_line() {
    let a = agent(true);
    let mut d = Debugger::attach(&a);
    d.break_at("shop.atto:3");
    // The thread ends after its last line, so the step never stops again.
    let last = { let a = a.clone(); std::thread::spawn(move || order(&a, 1)) };
    let stop = d.wait_stop();
    assert!(matches!(d.ask(Request::Step { stop_id: stop.id, mode: StepMode::Into, wait_ms: 100 }), Reply::Stepped { stop: None }));
    last.join().unwrap();
    assert!(a.armed(5), "a live step arms every line");
    assert!(matches!(d.ask(Request::Detach), Reply::Detached { .. }));
    assert!(nothing_armed(&a), "lines stayed armed");
    std::thread::sleep(Duration::from_millis(300));
    assert!(nothing_armed(&a), "lines were armed again");
}

#[test]
fn a_breakpoint_that_expires_or_is_replaced_frees_its_thread() {
    let a = agent(true);
    let guest = Guest::start(&a, 2);
    let mut d = Debugger::attach(&a);
    let mut patch = PatchSpec::new(vec![SiteSelector::parse("shop.atto:7").unwrap()], Action::Break { hold_ms: 300_000 });
    patch.id = Some("b1".into());
    patch.ttl_secs = 1;
    assert!(matches!(d.ask(Request::Apply { patch: patch.clone() }), Reply::Applied { .. }));
    d.wait_stop();
    assert!(eventually(|| d.stops(0, 0).is_empty()), "the breakpoint expired");

    patch.ttl_secs = 60;
    assert!(matches!(d.ask(Request::Apply { patch: patch.clone() }), Reply::Applied { .. }));
    let first = d.wait_stop();
    patch.when = Some("order < 0".into());
    assert!(matches!(d.ask(Request::Apply { patch }), Reply::Applied { replaced: true, .. }));
    assert!(eventually(|| d.stops(0, 0).is_empty()), "stop {} belongs to the old breakpoint", first.id);
    guest.finish();
}

#[test]
fn a_new_debugger_does_not_inherit_the_stops_of_a_lost_one() {
    let a = agent(true);
    let guest = Guest::start(&a, 1);
    let mut lost = Debugger::open(&a, 1, false).unwrap();
    let Reply::Applied { .. } = lost.break_with("shop.atto:7", 300_000, None) else { panic!() };
    lost.wait_stop();
    // Attach the moment the lease ends, often before the sweeper sees it.
    let mut next = None;
    assert!(eventually(|| { next = Debugger::open(&a, 60, false).ok(); next.is_some() }));
    let mut d = next.unwrap();
    assert!(d.stops(0, 0).is_empty() && matches!(d.ask(Request::Patches), Reply::Patches { patches } if patches.is_empty()));
    assert!(guest.keeps_running());
    guest.finish();
}

#[test]
fn a_connection_has_one_session() {
    let a = agent(true);
    let mut d = Debugger::attach(&a);
    let hello = |observer| Request::Hello { version: ADP_VERSION, client: "again".into(), token: None, session_secs: 60, observer };
    for observer in [false, true] { assert!(d.error(hello(observer)).contains("already has a session")); }
    assert!(matches!(d.ask(Request::Detach), Reply::Detached { .. }));
    assert!(matches!(d.ask(hello(false)), Reply::Hello { .. }));
}

#[test]
fn steps_count_frames_that_the_stack_leaves_out() {
    let a = agent(true);
    let mut d = Debugger::attach(&a);
    d.break_at("shop.atto:2");
    // The same 64 frames are reported at both depths.
    let frames = [(TOTAL, 1); 64];
    let ctx = RequestCtx::default();
    let guest = { let (a, ctx) = (a.clone(), ctx.clone()); std::thread::spawn(move || {
        for (site, depth) in [(1, 100), (4, 101), (5, 101), (2, 100)] {
            if a.armed(site) { a.fire_in(site, &ctx, &[Value::Int(1), Value::Int(2)][..if matches!(site, 2 | 5) { 2 } else { 1 }], &frames, depth); }
        }
    }) };
    let stop = d.wait_stop();
    assert_eq!(d.step(stop.id, StepMode::Over).expect("the next statement").line, 3);
    d.resume(None);
    guest.join().unwrap();
}

#[test]
fn a_large_site_list_fits_in_one_reply() {
    let fields: Vec<FieldDecl> = (0..64).map(|i| FieldDecl { name: format!("a_rather_long_variable_name_{i}"), ty: FieldTy::Int }).collect();
    let sites: Vec<SiteDecl> = (0..4_000).map(|i| SiteDecl { ordinal: i, semantic_id: format!("s{i}"), kind: SiteKind::Statement, symbol: "f".into(), file: "f.atto".into(), line: i, fields: fields.clone() }).collect();
    let a = Agent::new(AgentConfig::new(BuildIdentity::default(), sites));
    transport::serve(&a, &transport::Endpoint::parse("tcp:127.0.0.1:0").unwrap()).unwrap();
    let mut d = Debugger::attach(&a);
    let reply = d.ask(Request::Sites { filter: None, limit: 5_000 });
    let Reply::Sites { sites, total, .. } = &reply else { panic!("{reply:?}") };
    assert!(*total == 4_000 && !sites.is_empty() && sites.len() < 4_000, "{}", sites.len());
    write_frame(&mut Vec::new(), &Envelope { id: 1, body: reply }).unwrap();
}

#[test]
fn the_next_debugger_attaches_after_the_cleanup() {
    let a = agent(true);
    let guest = Guest::start(&a, 2);
    for round in 0..200 {
        let mut old = Debugger::attach(&a);
        old.break_at("shop.atto:7");
        old.break_at("shop.atto:3");
        old.wait_stop();
        let next = { let a = a.clone(); std::thread::spawn(move || loop {
            if let Ok(mut d) = Debugger::open(&a, 60, false) {
                let Reply::Patches { patches } = d.ask(Request::Patches) else { panic!() };
                let stops = d.stops(0, 0).len();
                let own = d.break_at("shop.atto:8").len();
                // Time for a late cleanup to take the new breakpoint away.
                std::thread::yield_now();
                let Reply::Patches { patches: kept } = d.ask(Request::Patches) else { panic!() };
                d.ask(Request::Detach);
                return (patches.len(), stops, own, kept.len());
            }
        }) };
        assert!(matches!(old.ask(Request::Detach), Reply::Detached { .. }));
        assert_eq!(next.join().unwrap(), (0, 0, 1, 1), "round {round}");
    }
    guest.finish();
}
