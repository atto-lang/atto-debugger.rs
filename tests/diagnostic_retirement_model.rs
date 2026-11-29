//! Bounded reference model for diagnostic writer retirement; no live runtime control.
use std::collections::{HashSet, VecDeque};
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State { phase: u8, allocated: bool, writers: u8 }
// phase: dormant, observing, retiring
fn explore(m: u8) -> Result<(usize, usize), &'static str> {
    let initial = State { phase: 0, allocated: false, writers: 0 };
    let mut seen = HashSet::from([initial]);
    let mut q = VecDeque::from([initial]);
    let mut edges = 0;
    while let Some(s) = q.pop_front() {
        if (s.phase == 0) != !s.allocated || (s.writers > 0 && !s.allocated) || s.writers > 2 {
            return Err("resource lifetime");
        }
        let mut next = Vec::new();
        if s.phase == 0 { next.push(State { phase: 1, allocated: true, ..s }); }
        if s.phase == 1 { next.push(State { phase: 2, ..s }); }
        if (s.phase == 1 || (s.phase == 2 && m == 1)) && s.writers < 2 {
            next.push(State { writers: s.writers + 1, ..s });
        }
        if s.writers > 0 { next.push(State { writers: s.writers - 1, ..s }); }
        if s.phase == 2 && (s.writers == 0 || m == 2) {
            next.push(State { phase: 0, allocated: false, ..s });
        }
        for n in next {
            edges += 1;
            if s.phase == 2 && n.writers > s.writers { return Err("new writer during retirement"); }
            if seen.insert(n) { q.push_back(n); }
        }
    }
    Ok((seen.len(), edges))
}
#[test]
fn retirement_preserves_writer_resource_lifetime() {
    assert_eq!(explore(0).unwrap(), (7, 11));
}
#[test]
fn rejects_late_admission_and_premature_release() {
    assert!(explore(1).is_err());
    assert!(explore(2).is_err());
}
