//! Bounded single-worker cancellation/suspension reference model.
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Phase { Ready, Suspended, Resumed, Done }
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State {
    phase: Phase,
    control: bool,
    cleanup: u8,
    background: u8,
    diagnostics_full: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mutation { None, BlockControl, IgnoreControl, LoseWake, DoubleCleanup }
fn finish(s: State, m: Mutation) -> State {
    State { phase: Phase::Done, control: false,
        cleanup: s.cleanup + if m == Mutation::DoubleCleanup { 2 } else { 1 }, ..s }
}
fn next(s: State, m: Mutation) -> Vec<State> {
    if s.control {
        if m == Mutation::BlockControl && s.diagnostics_full { return vec![]; }
        let mut out = vec![finish(s, m)];
        if m == Mutation::IgnoreControl && s.background > 0 {
            out.push(State { background: s.background - 1, ..s });
        }
        return out;
    }
    let mut out = Vec::new();
    if s.phase != Phase::Done {
        out.push(State { control: true, ..s });
    }
    match s.phase {
        Phase::Ready => out.push(State { phase: Phase::Suspended, ..s }),
        Phase::Suspended if m != Mutation::LoseWake =>
            out.push(State { phase: Phase::Resumed, ..s }),
        Phase::Resumed => out.push(finish(s, m)),
        _ => {}
    }
    if s.background > 0 {
        out.push(State { background: s.background - 1, ..s });
    }
    out
}
fn terminal(s: State) -> bool {
    s.phase == Phase::Done && s.background == 0 && !s.control
}
fn explore(m: Mutation) -> Result<(usize, usize), &'static str> {
    let initial = [false, true].map(|diagnostics_full| State {
        phase: Phase::Ready, control: false, cleanup: 0, background: 2, diagnostics_full,
    });
    let mut seen = HashSet::from(initial);
    let mut queue = VecDeque::from(initial);
    let mut predecessors: HashMap<State, Vec<State>> = HashMap::new();
    let mut terminals = VecDeque::new();
    let mut edges = 0;
    while let Some(s) = queue.pop_front() {
        if s.cleanup != u8::from(s.phase == Phase::Done) || s.background > 2 {
            return Err("cleanup or bounds");
        }
        if terminal(s) { terminals.push_back(s); }
        let successors = next(s, m);
        if successors.is_empty() && !terminal(s) { return Err("unfinished dead end"); }
        if s.phase == Phase::Suspended && !s.control {
            if !successors.iter().any(|n| n.phase == Phase::Resumed && !n.control) {
                return Err("missing completion wake");
            }
            if s.background > 0 && !successors.iter().any(|n| n.background + 1 == s.background && n.phase == s.phase) {
                return Err("suspension blocks unrelated work");
            }
        }
        for n in successors {
            edges += 1;
            if s.control && (n.control || n.phase != Phase::Done || n.background != s.background) {
                return Err("control priority");
            }
            predecessors.entry(n).or_default().push(s);
            if seen.insert(n) { queue.push_back(n); }
        }
    }
    let mut can_finish: HashSet<_> = terminals.iter().copied().collect();
    while let Some(s) = terminals.pop_front() {
        for p in predecessors.get(&s).into_iter().flatten() {
            if can_finish.insert(*p) { terminals.push_back(*p); }
        }
    }
    if can_finish != seen { return Err("some states cannot finish"); }
    Ok((seen.len(), edges))
}
#[test]
fn single_worker_control_and_cleanup() {
    let (states, edges) = explore(Mutation::None).unwrap();
    assert_eq!((states, edges), (42, 70));
}
#[test]
fn detects_four_bad_schedulers() {
    for m in [Mutation::BlockControl, Mutation::IgnoreControl, Mutation::LoseWake, Mutation::DoubleCleanup] {
        assert!(explore(m).is_err(), "surviving mutant: {m:?}");
    }
}
