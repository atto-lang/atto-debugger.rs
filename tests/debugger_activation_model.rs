//! Finite abstract lifecycle model; not a transport, runtime, or authorization implementation.
use std::collections::{HashSet, VecDeque};

const LIMIT: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Phase { Disabled, Starting, Listening, Attached, Stopping }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct State { capable: bool, phase: Phase, generation: u8, issued: u8 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Cli, Api, UntrustedEnable, UntrustedDisable, UntrustedAttach,
    Disable, Detach, Expire, Attach, Finish(u8), Fail(u8), Cleanup(u8),
}

fn initial(capable: bool) -> State {
    State { capable, phase: Phase::Disabled, generation: 0, issued: 0 }
}

fn step(mut s: State, a: Action) -> State {
    use Action::*;
    use Phase::*;
    if !s.capable { return s; }
    match a {
        Cli | Api if s.phase == Disabled && s.generation < LIMIT => {
            s.generation += 1;
            s.phase = Starting;
        }
        Finish(g) if s.phase == Starting && g == s.generation => s.phase = Listening,
        Attach if s.phase == Listening && s.issued < LIMIT => {
            s.issued += 1;
            s.phase = Attached;
        }
        Detach | Expire if s.phase == Attached => s.phase = Listening,
        Disable if matches!(s.phase, Starting | Listening | Attached) => s.phase = Stopping,
        Fail(g) if s.phase == Starting && g == s.generation => s.phase = Stopping,
        Cleanup(g) if s.phase == Stopping && g == s.generation => s.phase = Disabled,
        _ => {}
    }
    s
}

// These are abstract observations, not a real authorization predicate.
fn listening(s: State) -> bool { matches!(s.phase, Phase::Listening | Phase::Attached) }
fn recording(s: State) -> bool { s.phase == Phase::Attached }
fn permits(s: State, ticket: u8) -> bool {
    s.capable && recording(s) && ticket != 0 && ticket == s.issued
}

fn actions() -> Vec<Action> {
    use Action::*;
    let mut a = vec![Cli, Api, UntrustedEnable, UntrustedDisable, UntrustedAttach,
                     Disable, Detach, Expire, Attach];
    for g in 0..=LIMIT { a.extend([Finish(g), Fail(g), Cleanup(g)]); }
    a
}

#[test]
fn exhaustive_activation_graph() {
    use Action::*;
    use Phase::*;
    let mut queue = VecDeque::from([initial(true), initial(false)]);
    let mut seen = HashSet::new();
    let mut edges = 0;
    let mut checks = 0;
    while let Some(s) = queue.pop_front() {
        if !seen.insert(s) { continue; }
        assert!(s.capable || s == initial(false));
        assert!(s.phase == Disabled || s.generation > 0);
        assert!(s.phase != Attached || s.issued > 0);
        assert!(!recording(s) || listening(s));
        if matches!(s.phase, Disabled | Starting | Stopping) {
            assert!(!listening(s));
            assert!(!recording(s));
        }
        for ticket in 0..=LIMIT {
            if permits(s, ticket) {
                assert_eq!(s.phase, Attached);
                assert_eq!(ticket, s.issued);
                assert_ne!(ticket, 0);
            }
            if ticket < s.issued || s.phase != Attached {
                assert!(!permits(s, ticket));
            }
        }
        assert_eq!(step(s, Cli), step(s, Api));
        for a in actions() {
            checks += 1;
            let n = step(s, a);
            assert!(n.generation >= s.generation && n.issued >= s.issued);
            if matches!(a, UntrustedEnable | UntrustedDisable | UntrustedAttach) {
                assert_eq!(s, n);
            }
            if let Finish(g) | Fail(g) | Cleanup(g) = a {
                if g != s.generation { assert_eq!(s, n); }
            }
            if n.generation > s.generation {
                assert_eq!(s.phase, Disabled);
                assert_eq!(n.phase, Starting);
                assert!(matches!(a, Cli | Api));
            }
            if n.issued > s.issued {
                assert_eq!(s.phase, Listening);
                assert_eq!(n.phase, Attached);
                assert_eq!(a, Attach);
            }
            if matches!(a, Disable | Detach | Expire) {
                assert!(!permits(n, s.issued));
            }
            if s != n { edges += 1; queue.push_back(n); }
        }
    }
    assert_eq!((seen.len(), edges, checks), (56, 105, 1176));
}

#[test]
fn detach_reissue_and_restart_fence_old_authority() {
    use Action::*;
    let s = step(step(step(initial(true), Cli), Finish(1)), Attach);
    assert!(permits(s, 1));
    let s = step(s, Expire);
    assert!(!permits(s, 1));
    let s = step(s, Attach);
    assert!(permits(s, 2));
    assert!(!permits(s, 1));
    let s = step(s, Disable);
    assert!(!permits(s, 2));
    let s = step(step(s, Cleanup(1)), Api);
    assert_eq!(step(s, Finish(1)), s);
    assert_eq!(step(s, Cleanup(1)), s);
    let s = step(step(s, Finish(2)), Attach);
    assert!(permits(s, 3));
    assert!(!permits(s, 1));
    assert!(!permits(s, 2));
}

#[test]
fn failure_and_stripped_capability_are_closed() {
    use Action::*;
    let s = step(initial(true), Api);
    let s = step(s, Fail(1));
    assert!(!listening(s));
    assert_eq!(step(s, Finish(1)), s);
    assert_eq!(step(s, Api), s);
    assert_eq!(step(s, Cleanup(1)).phase, Phase::Disabled);
    let s = initial(false);
    for a in actions() { assert_eq!(step(s, a), s); }
}
