//! Bounded offline observer accounting model. Not a runtime buffer implementation.
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State { guest: u8, buffered: u8, drained: u8, lost: u8 }

fn check(mutation: u8) -> Result<(usize, usize), &'static str> {
    let initial = State { guest: 0, buffered: 0, drained: 0, lost: 0 };
    let mut seen = HashSet::from([initial]);
    let mut queue = VecDeque::from([initial]);
    let mut edges = 0;
    while let Some(s) = queue.pop_front() {
        if s.buffered > 2 || s.buffered + s.drained + s.lost != s.guest {
            return Err("observer accounting");
        }
        let mut successors = Vec::new();
        if s.guest < 4 {
            if s.buffered < 2 {
                successors.push(State { guest: s.guest + 1, buffered: s.buffered + 1, ..s });
            } else if mutation != 1 {
                successors.push(State { guest: s.guest + 1, lost: s.lost + u8::from(mutation != 2), ..s });
            }
            if !successors.iter().any(|n| n.guest == s.guest + 1) {
                return Err("observer blocks guest");
            }
        }
        if s.buffered > 0 {
            successors.push(State { buffered: s.buffered - 1, drained: s.drained + 1, ..s });
        }
        for n in successors {
            edges += 1;
            if seen.insert(n) { queue.push_back(n); }
        }
    }
    Ok((seen.len(), edges))
}

#[test]
fn full_observer_does_not_block_guest_and_accounts_for_loss() {
    assert_eq!(check(0).unwrap(), (21, 25));
}

#[test]
fn rejects_blocking_observer_and_unaccounted_loss() {
    assert!(check(1).is_err());
    assert!(check(2).is_err());
}
