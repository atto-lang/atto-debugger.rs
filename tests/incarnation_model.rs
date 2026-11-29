//! Finite actor-incarnation model; not a production scheduler implementation.
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State {
    generation: u8,
    phase: u8, // 0 waiting, 1 runnable, 2 terminal
    outstanding: u8, // bit per generation; at most one completion per generation
    cleanups: [u8; 2],
}
fn explore(accept_stale: bool, duplicate_cleanup: bool) -> Result<(usize, usize), &'static str> {
    let initial = State { generation: 0, phase: 0, outstanding: 1, cleanups: [0; 2] };
    let mut seen = HashSet::from([initial]);
    let mut queue = VecDeque::from([initial]);
    let mut edges = 0;
    while let Some(s) = queue.pop_front() {
        let g = usize::from(s.generation);
        if s.cleanups[g] != u8::from(s.phase == 2)
            || (g == 1 && s.cleanups[0] != 1) {
            return Err("cleanup conservation");
        }
        let mut successors = Vec::new();
        if s.phase != 2 {
            let mut n = s;
            n.phase = 2;
            n.cleanups[g] += if duplicate_cleanup { 2 } else { 1 };
            successors.push(n);
        } else if g == 0 {
            successors.push(State { generation: 1, phase: 0, outstanding: s.outstanding | 2, ..s });
        }
        for delivery in 0..2 {
            let bit = 1 << delivery;
            if s.outstanding & bit == 0 { continue; }
            let mut n = s;
            n.outstanding &= !bit;
            if s.phase == 0 && (delivery == g || accept_stale) { n.phase = 1; }
            if delivery != g && (n.phase != s.phase || n.cleanups != s.cleanups) {
                return Err("stale completion changed current incarnation");
            }
            successors.push(n);
        }
        for n in successors {
            edges += 1;
            if seen.insert(n) { queue.push_back(n); }
        }
    }
    Ok((seen.len(), edges))
}

#[test]
fn generation_fenced_completion() {
    assert_eq!(explore(false, false).unwrap(), (12, 18));
}
#[test]
fn rejects_bad_incarnation_models() {
    assert!(explore(true, false).is_err());
    assert!(explore(false, true).is_err());
}
