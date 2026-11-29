//! Finite abstract ownership-transfer model; not runtime implementation.
use std::collections::{HashSet, VecDeque};
#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct State { mode: u8, owner: u8, copies: u8, cleanup: u8 }
// mode: parallel, draining, single; owner: queued, worker0, worker1, suspended, retired.
fn explore(m: u8) -> Result<(usize, usize), &'static str> {
    let initial = State { mode: 0, owner: 0, copies: 1, cleanup: 0 };
    let mut seen = HashSet::from([initial]);
    let mut q = VecDeque::from([initial]);
    let mut edges = 0;
    while let Some(s) = q.pop_front() {
        if s.copies != u8::from(s.owner != 4) || s.cleanup != u8::from(s.owner == 4) {
            return Err("linear resource conservation");
        }
        if s.mode == 2 && s.owner == 2 { return Err("retired worker still owns continuation"); }
        let mut ns = Vec::new();
        if s.mode == 0 { ns.push(State { mode: 1, ..s }); }
        if s.mode == 1 && (s.owner != 1 && s.owner != 2 || m == 1) {
            let n = State { mode: 2, ..s };
            if s.owner == 1 || s.owner == 2 { return Err("nonquiescent switch"); }
            ns.push(n);
        }
        match s.owner {
            0 if s.mode != 1 => {
                ns.push(State { owner: 1, ..s });
                if s.mode == 0 { ns.push(State { owner: 2, ..s }); }
            }
            1 | 2 => {
                ns.push(State { owner: 3, copies: if m == 2 { 2 } else { 1 }, ..s });
                ns.push(State { owner: 4, copies: 0, cleanup: 1, ..s });
            }
            3 => {
                ns.push(State { owner: 0, copies: if m == 3 { 0 } else { 1 }, ..s });
                ns.push(State { owner: 4, copies: 0, cleanup: if m == 4 { 2 } else { 1 }, ..s });
            }
            _ => {}
        }
        for n in ns { edges += 1; if seen.insert(n) { q.push_back(n); } }
    }
    Ok((seen.len(), edges))
}
#[test]
fn ownership_preserved_in_finite_model() {
    assert_eq!(explore(0).unwrap(), (14, 27));
}
#[test]
fn detects_ownership_mutations() {
    for m in 1..=4 { assert!(explore(m).is_err(), "surviving mutation {m}"); }
}
