//! The reader of `atto-actor-events-v1`, on files that compiled programs wrote:
//! guests of atto-source.llvm (family, pressure) and atto-source.cranelift (failures).
use atto_debugger::{read_actor_events, ActorState};
use std::io::Write;
use std::process::{Command, Stdio};

const FAMILY: &str = include_str!("fixtures/native-actor-events/family.tsv");
const FAILURES: &str = include_str!("fixtures/native-actor-events/failures.tsv");
const PRESSURE: &str = include_str!("fixtures/native-actor-events/pressure.tsv");

fn cli(args: &[&str], input: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atto-debugger"))
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().expect("start offline CLI");
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes()); // it may have refused its arguments
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}
fn refused(text: &str) -> bool { read_actor_events(text.as_bytes()).is_err() }

#[test]
fn prints_what_the_actors_did() {
    for (args, input, expected) in [
        (&["actors"][..], FAMILY, include_str!("fixtures/native-actor-events/family.actors")),
        (&["actors"], FAILURES, include_str!("fixtures/native-actor-events/failures.actors")),
        (&["actors"], PRESSURE, include_str!("fixtures/native-actor-events/pressure.actors")),
        (&["actor-timeline"], FAILURES, include_str!("fixtures/native-actor-events/failures.timeline")),
        (&["actor-timeline", "4"], FAMILY, include_str!("fixtures/native-actor-events/family.timeline-4")),
    ] {
        assert_eq!(cli(args, input), (0, expected.into(), String::new()), "{args:?}");
    }
}

#[test]
fn a_failed_actor_leaves_a_message_behind() {
    let log = read_actor_events(FAILURES.as_bytes()).unwrap();
    let fragile = &log.actors[&1];
    assert_eq!((fragile.state, fragile.incarnation, fragile.failures, fragile.received, fragile.unreceived),
        (ActorState::Failed, 4, 4, 5, Some(1)));
    assert!(log.timeline(None).unwrap().contains("send 5 to Fragile#1, never received\n"));
}

#[test]
fn dropped_events_are_unknown_and_not_zero() {
    let log = read_actor_events(PRESSURE.as_bytes()).unwrap();
    assert!(log.actors[&0].dropped > 0 && log.actors[&1].dropped > 0);
    assert_eq!((log.actors[&1].spawned_by, log.actors[&1].unreceived), (None, None));
    assert!(!log.timeline(None).unwrap().contains("never received"));
}

#[test]
fn a_damaged_file_is_refused() {
    for text in [FAMILY, FAILURES, PRESSURE] {
        let lines: Vec<_> = text.lines().collect();
        let join = |lines: &[&str]| lines.join("\n") + "\n";
        assert!(!refused(&join(&lines)));
        // Every line of a short file, every seventh of the long one.
        for at in (0..lines.len()).step_by(if lines.len() > 100 { 7 } else { 1 }) {
            let mut less = lines.clone();
            less.remove(at);
            assert!(refused(&join(&less)), "without line {}", at + 1);
            let mut twice = lines.clone();
            twice.insert(at, lines[at]);
            assert!(refused(&join(&twice)), "line {} twice", at + 1);
            // The order of the actor lines means nothing.
            if at + 1 < lines.len() && !(lines[at].starts_with("actor") && lines[at + 1].starts_with("actor")) {
                let mut swapped = lines.clone();
                swapped.swap(at, at + 1);
                assert!(refused(&join(&swapped)), "line {} after the next", at + 1);
            }
        }
    }
    for end in 0..FAMILY.len() { assert!(refused(&FAMILY[..end]), "only {end} bytes"); }
}

#[test]
fn impossible_events_are_refused() {
    for (from, to) in [
        ("actor-events-v1\n", "actor-events-v2\n"),
        ("actor\t4\tChild\t3\t0", "actor\t4\tCh\u{1b}ild\t3\t0"),       // would reach the terminal
        ("actor\t4\tChild\t3\t0", "actor\t4\tChild\t4\t0"),
        ("actor\t0\tmain", "actor\t7\tmain"),
        ("event\t0\t", "event\t00\t"),
        ("event\t9\t1\t1", "event\t10\t1\t1"),                           // a gap, but nothing was dropped
        ("event\t9\t1\t1", "event\t9\t1\t2"),                            // another incarnation without a restart
        ("1\tspawn\t4\t-", "1\tsend\t4\t9"),                             // the receiver does not exist yet
        ("1\tspawn\t4\t-", "1\tspawn\t1\t-"),                            // spawned twice
        ("1\tsend\t4\t0", "1\tsend\t4\t1"),                              // the same message twice
        ("event\t6\t4\t1\t1\treceive\t-\t0", "event\t6\t4\t1\t1\treceive\t-\t7"), // never sent
        ("event\t7\t4\t1\t1\treceive\t-\t1", "event\t7\t4\t1\t1\tstop\t-\t-"),    // it goes on after its end
        ("event\t7\t4\t1\t1\treceive\t-\t1", "event\t7\t4\t2\t1\trestart\t-\t-"), // no failure before it
        ("1\tstop\t-\t-", "1\tpaused\t-\t-"),
    ] {
        assert!(FAMILY.contains(from), "{from:?}");
        assert!(refused(&FAMILY.replacen(from, to, 1)), "{to:?}");
    }
}

#[test]
fn wrong_use_prints_no_partial_result() {
    let cut = &FAMILY[..FAMILY.len() - 1];
    for (args, input, code) in [
        (&["actors"][..], cut, 1),
        (&["actor-timeline", "9"], FAMILY, 1),
        (&["actor-timeline", "Child"], FAMILY, 2),
        (&["actors", "4"], FAMILY, 2),
    ] {
        let (status, out, err) = cli(args, input);
        assert!(status == code && out.is_empty() && !err.is_empty(), "{args:?}");
    }
}
