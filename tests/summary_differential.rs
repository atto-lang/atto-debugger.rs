//! Exhaustive differential check of the actual offline Rust summary implementation.
use atto_debugger::summarize;

#[derive(Clone, Copy)]
struct Event { boot: u8, sequence: u64, incarnation: u8 }

// Independent grouped oracle: inspect each boot separately in input order.
fn oracle(events: &[Event]) -> Option<(usize, usize, usize)> {
    let mut streams = 0;
    let mut actors = 0;
    let mut gaps = 0;
    for boot in 0..2 {
        let group: Vec<_> = events.iter().filter(|e| e.boot == boot).collect();
        if group.is_empty() { continue; }
        streams += 1;
        for pair in group.windows(2) {
            if pair[0].sequence >= pair[1].sequence { return None; }
            if pair[1].sequence > pair[0].sequence + 1 { gaps += 1; }
        }
        for incarnation in 0..2 {
            if group.iter().any(|e| e.incarnation == incarnation) { actors += 1; }
        }
    }
    Some((streams, actors, gaps))
}

fn visit(events: &mut Vec<Event>, remaining: usize, counts: &mut [usize; 2]) {
    if !events.is_empty() {
        let build = "a".repeat(64);
        let mut capture = String::new();
        use std::fmt::Write;
        for e in events.iter() {
            writeln!(&mut capture, "instance\tb{}\t{}\t{}\tactor\t{}\tsend",
                e.boot, build, e.sequence, e.incarnation).unwrap();
        }
        let expected = oracle(events);
        let actual = summarize(capture.as_bytes());
        match (expected, actual) {
            (Some(expected), Ok(actual)) => {
                assert_eq!((actual.streams, actual.actors, actual.sequence_gaps), expected);
                assert_eq!(actual.events, events.len());
                assert_eq!(actual.counts.get("send"), Some(&events.len()));
                counts[0] += 1;
            }
            (None, Err(_)) => counts[1] += 1,
            (expected, actual) => panic!("oracle mismatch: {expected:?} / {actual:?}"),
        }
    }
    if remaining == 0 { return; }
    for boot in 0..2 {
        for sequence in [0, 1, 3] {
            for incarnation in 0..2 {
                events.push(Event { boot, sequence, incarnation });
                visit(events, remaining - 1, counts);
                events.pop();
            }
        }
    }
}

#[test]
fn all_short_event_sequences_match_grouped_oracle() {
    let mut counts = [0; 2];
    visit(&mut Vec::new(), 4, &mut counts);
    assert_eq!(counts, [1804, 20816]);
}
