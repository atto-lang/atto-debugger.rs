//! Finite abstract model, not an implementation of a runtime scheduler.
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Mode { Parallel, Draining, Single }

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State {
    mode: Mode,
    pending: [u8; 2],
    done: [u8; 2],
    workers: [Option<usize>; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mutation { None, Overlap, EarlySwitch, DispatchWhileDraining }

fn valid(s: State) -> bool {
    (s.mode != Mode::Single || s.workers[1].is_none())
        && (0..2).all(|d| {
            let active = s.workers.iter().filter(|&&w| w == Some(d)).count() as u8;
            active <= 1 && s.pending[d] + s.done[d] + active == 2
        })
}

fn successors(s: State, mutant: Mutation) -> Vec<State> {
    let mut out = Vec::new();
    if s.mode == Mode::Parallel {
        out.push(State { mode: Mode::Draining, ..s });
    }
    if s.mode == Mode::Draining
        && (s.workers.iter().all(Option::is_none) || mutant == Mutation::EarlySwitch) {
        out.push(State { mode: Mode::Single, ..s });
    }
    for w in 0..2 {
        if let Some(d) = s.workers[w] {
            let mut n = s;
            n.workers[w] = None;
            n.done[d] += 1;
            out.push(n);
        } else if (s.mode != Mode::Draining || mutant == Mutation::DispatchWhileDraining)
            && (s.mode != Mode::Single || w == 0) {
            for d in 0..2 {
                if s.pending[d] > 0
                    && (!s.workers.contains(&Some(d)) || mutant == Mutation::Overlap) {
                    let mut n = s;
                    n.workers[w] = Some(d);
                    n.pending[d] -= 1;
                    out.push(n);
                }
            }
        }
    }
    out
}

fn explore(mutant: Mutation) -> Result<(usize, usize), &'static str> {
    let initial = State { mode: Mode::Parallel, pending: [2; 2], done: [0; 2], workers: [None; 2] };
    let mut seen = HashSet::from([initial]);
    let mut queue = VecDeque::from([initial]);
    let mut edges = 0;
    let mut terminal = false;
    while let Some(s) = queue.pop_front() {
        if !valid(s) { return Err("state invariant"); }
        if s.mode == Mode::Single && s.done == [2; 2] { terminal = true; }
        let next = successors(s, mutant);
        if next.is_empty() && s.done != [2; 2] { return Err("unfinished dead end"); }
        for n in next {
            edges += 1;
            if s.mode == Mode::Draining {
                if n.pending != s.pending { return Err("dispatch while draining"); }
                if n.mode == Mode::Single && s.workers.iter().any(Option::is_some) {
                    return Err("nonquiescent activation");
                }
            }
            if seen.insert(n) { queue.push_back(n); }
        }
    }
    if !terminal { return Err("no completed single-worker state"); }
    Ok((seen.len(), edges))
}

#[test]
fn bounded_scheduler_invariants() {
    let (states, edges) = explore(Mutation::None).unwrap();
    println!("checked {states} states and {edges} transitions");
    assert!(states > 1 && edges > states);
}

#[test]
fn model_rejects_unsafe_mutations() {
    for mutant in [Mutation::Overlap, Mutation::EarlySwitch, Mutation::DispatchWhileDraining] {
        assert!(explore(mutant).is_err(), "missed mutation: {mutant:?}");
    }
}
