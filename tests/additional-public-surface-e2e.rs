//! Additional tests for the public, host-only surface: the legacy TSV
//! summary, launch-intent validation, and the v1 event summary.
use atto_debugger::{launch_intent, summarize, LaunchIntent};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn summarize_counts_events_gaps_and_streams() {
    let input = "inst\tboot1\t\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t0\tactor1\t1\tspawn\n\
        inst\tboot1\t\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t2\tactor1\t1\tsend\n\
        inst\tboot1\t\
        aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t4\tactor1\t1\treceive\n";
    let s = summarize(input.as_bytes()).unwrap();
    assert_eq!(s.events, 3);
    assert_eq!(s.sequence_gaps, 2, "two jumps: 0 -> 2 and 2 -> 4");
    assert_eq!(s.streams, 1);
    assert_eq!(s.actors, 1);
    assert_eq!(s.counts.get("spawn"), Some(&1));
    assert_eq!(s.counts.get("receive"), Some(&1));
}

#[test]
fn summarize_rejects_malformed_rows_and_unknown_kinds() {
    assert!(summarize("only\tthree\tfields\n".as_bytes()).is_err());
    assert!(summarize("inst\tboot\tshort\t0\tactor\t1\tspawn\n".as_bytes()).is_err());
    assert!(summarize(
        "inst\tboot\taaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t0\tactor\t1\tteleport\n"
            .as_bytes()
    ).is_err());
    assert!(
        summarize("".as_bytes()).is_err(),
        "empty capture must be rejected"
    );
}

#[test]
fn launch_intent_requires_declared_capability() {
    assert_eq!(
        launch_intent(&args(&["--capability=none"])).unwrap(),
        LaunchIntent::Dormant
    );
    assert_eq!(
        launch_intent(&args(&["--capability=dynamic", "--debugger"])).unwrap(),
        LaunchIntent::RequestLocalDiagnostics
    );
    assert_eq!(
        launch_intent(&args(&[
            "--capability=dynamic",
            "--debugger",
            "--debugger-port=9229"
        ]))
        .unwrap(),
        LaunchIntent::RequestTcpDiagnostics(9229)
    );
    assert!(
        launch_intent(&args(&["--debugger"])).is_err(),
        "missing capability"
    );
    assert!(
        launch_intent(&args(&["--capability=none", "--debugger"])).is_err(),
        "stripped build"
    );
    assert!(
        launch_intent(&args(&["--capability=dynamic", "--debugger-port=9229"])).is_err(),
        "port without activation"
    );
    assert!(launch_intent(&args(&[
        "--capability=dynamic",
        "--debugger",
        "--debugger-port=0"
    ]))
    .is_err());
    assert!(launch_intent(&args(&[
        "--capability=dynamic",
        "--debugger",
        "--debugger-port=99999"
    ]))
    .is_err());
    assert!(launch_intent(&args(&["--capability=dynamic", "--bogus"])).is_err());
    assert!(launch_intent(&args(&["--capability=dynamic", "--capability=none"])).is_err());
}

#[test]
fn summarize_v1_accepts_checked_in_fixture_and_rejects_duplicates() {
    let row = include_str!("fixtures/event-v1.tsv");
    let s = atto_debugger::summarize_v1(row.as_bytes()).unwrap();
    assert!(s.events >= 1);
    assert!(atto_debugger::summarize_v1((row.to_string() + row).as_bytes()).is_err());
}
