use atto_debugger::summarize_v1;

fn row(instance: &str, boot: &str, artifact: char, seq: u64) -> String {
    format!(
        "atto-debug-event-v1\t{instance}\t{boot}\t{}\t{}\t{}\t{}\t{seq}\tworker\t1\tsend\t0\n",
        "a".repeat(64), artifact.to_string().repeat(64), "c".repeat(64), "d".repeat(64)
    )
}

#[test]
fn independent_boots_do_not_create_cross_stream_gaps() {
    let input = row("node", "boot1", 'b', u64::MAX - 1)
        + &row("node", "boot2", 'b', 0)
        + &row("node", "boot1", 'b', u64::MAX);
    let result = summarize_v1(input.as_bytes()).unwrap();
    assert_eq!(result.events, 3);
    assert_eq!(result.streams, 2);
    assert_eq!(result.actor_incarnations, 2);
    assert_eq!(result.gap_intervals, 0);
}

#[test]
fn duplicate_terminal_sequence_and_conflicting_build_reject_entire_capture() {
    let first = row("node", "boot1", 'b', u64::MAX);
    for second in [
        row("node", "boot1", 'b', u64::MAX),
        row("node", "boot1", 'b', 0),
        row("node", "boot2", 'e', 0),
    ] {
        assert!(summarize_v1((first.clone() + &second).as_bytes()).is_err());
    }
}
