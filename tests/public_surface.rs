//! External-consumer tests for the public offline analysis surface:
//! `summarize`, `compare_guest`, `check_space_turns` and `launch_intent`.
//! Mirrors how a downstream crate sees the library — no private helpers,
//! no feature gates — and pins the declared budgets and identity rules.
use atto_debugger::{check_space_turns, compare_guest, launch_intent, summarize, LaunchIntent};

// ---- summarize: TSV semantics, budgets and identity boundaries ----

fn tsv_line(instance: &str, boot: &str, digest: &str, seq: u64, actor: &str, kind: &str) -> String {
    format!("{instance}\t{boot}\t{digest}\t{seq}\t{actor}\t0\t{kind}\n")
}

#[test]
fn summarize_accepts_crlf_and_rejects_wrong_arity() {
    let row = tsv_line("i", "b", &"a".repeat(64), 0, "actor", "spawn");
    let crlf = row.replace('\n', "\r\n");
    let ok = summarize(crlf.as_bytes()).unwrap();
    assert_eq!((ok.events, ok.streams, ok.actors), (1, 1, 1));
    // Too few and too many fields are both errors; the seventh field is the kind.
    assert!(summarize("i\tb\ta\t0\tactor\n".as_bytes()).is_err());
    assert!(summarize((row.clone() + "\textra").as_bytes()).is_err());
}

#[test]
fn summarize_counts_sequence_gaps_per_stream_only() {
    let d = "c".repeat(64);
    let input = tsv_line("i", "b", &d, 0, "a", "spawn")
        + &tsv_line("i", "b", &d, 5, "a", "stop")
        + &tsv_line("j", "b", &d, 0, "a", "spawn"); // separate stream, no gap
    let s = summarize(input.as_bytes()).unwrap();
    assert_eq!((s.events, s.streams, s.sequence_gaps), (3, 2, 1));
    // Sequence restarts per boot: a new boot with seq 0 is not a gap.
    let two_boots = tsv_line("i", "b1", &d, 0, "a", "spawn") + &tsv_line("i", "b2", &d, 0, "a", "spawn");
    assert_eq!(summarize(two_boots.as_bytes()).unwrap().sequence_gaps, 0);
}

#[test]
fn summarize_enforces_event_budget() {
    let d = "e".repeat(64);
    let mut input = String::new();
    for seq in 0..=10_000 {
        input.push_str(&tsv_line("i", "b", &d, seq, "a", "spawn"));
    }
    let err = summarize(input.as_bytes()).unwrap_err();
    assert!(err.contains("budget"), "unexpected error: {err}");
}

// ---- compare_guest: declared-outcome receipts ----

fn receipt(workers: u8) -> String {
    format!(
        "scheduler-guest-v0\t{}\t{}\t{workers}\tcomplete\t42\t2\t0\t0\n",
        "a".repeat(64),
        "b".repeat(64)
    )
}

#[test]
fn guest_receipt_requires_two_compatible_matching_receipts() {
    assert!(compare_guest((receipt(1) + &receipt(4)).as_bytes()).is_ok());
    // Same worker count: incompatible comparison.
    assert!(compare_guest((receipt(1) + &receipt(1)).as_bytes()).is_err());
    // A third receipt is outside the declared pair.
    assert!(compare_guest((receipt(1) + &receipt(4) + &receipt(4)).as_bytes()).is_err());
    // Empty input has no first receipt.
    assert!(compare_guest(&[][..]).is_err());
}

#[test]
fn guest_receipt_rejects_unknown_identity_or_outcome() {
    let good = receipt(1);
    let bad_identity = format!("scheduler-guest-v1{}", &good["scheduler-guest-v0".len()..]);
    assert!(compare_guest((bad_identity + &receipt(4)).as_bytes()).is_err());
    // Outcome drift from the fixed oracle (42, 2, 0, 0) fails the second receipt.
    let drifted = receipt(4).replace("complete\t42", "complete\t41");
    assert!(compare_guest((good + &drifted).as_bytes()).is_err());
}

// ---- check_space_turns: flat guest-space interval checking ----

fn space_row(n: u64, space: &str, thread: &str, turn: &str, action: &str) -> String {
    format!(
        "space-turn-v1\trun\t{}\t{n}\t{space}\t{thread}\t{turn}\t{action}\n",
        "d".repeat(64)
    )
}

#[test]
fn space_turns_count_completed_intervals() {
    let input = space_row(0, "a", "t1", "x", "enter")
        + &space_row(1, "a", "t1", "x", "exit")
        + &space_row(2, "b", "t2", "y", "enter")
        + &space_row(3, "b", "t2", "y", "exit");
    assert_eq!(check_space_turns(input.as_bytes()).unwrap(), 2);
    // Unfinished trailing interval is rejected, not counted.
    let unfinished = input + &space_row(4, "c", "t3", "z", "enter");
    assert!(check_space_turns(unfinished.as_bytes()).is_err());
}

#[test]
fn space_turns_enforce_single_identity_and_ordered_ordinals() {
    let enter = space_row(0, "a", "t1", "x", "enter");
    let exit = space_row(1, "a", "t1", "x", "exit");
    assert!(check_space_turns((enter.clone() + &exit).as_bytes()).is_ok());
    // Mixed run identity across rows.
    let other_run = enter.replace("\trun\t", "\tother\t");
    assert!(check_space_turns((other_run + &exit).as_bytes()).is_err());
    // Reordered ordinal (second row is not ordinal 1).
    let bad_ordinal = enter + &space_row(3, "a", "t1", "x", "exit");
    assert!(check_space_turns(bad_ordinal.as_bytes()).is_err());
    // Empty capture completes nothing.
    assert!(check_space_turns(&[][..]).is_err());
}

// ---- launch_intent: offline activation matrix ----

fn intent(args: &[&str]) -> Result<LaunchIntent, &'static str> {
    launch_intent(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

#[test]
fn launch_intent_matrix_and_error_kinds() {
    assert_eq!(intent(&["--capability=none", "--debugger"]), Err("stripped build cannot request diagnostics"));
    assert_eq!(intent(&["--capability=dynamic", "--debugger-port=9"]), Err("port does not activate diagnostics"));
    assert_eq!(intent(&["--capability=dynamic", "--debugger", "--debugger-port=0"]), Err("invalid port"));
    assert_eq!(intent(&["--capability=dynamic", "--debugger", "--debugger-port=65536"]), Err("invalid port"));
    assert_eq!(intent(&["--capability=dynamic", "--debugger", "--debugger", "--capability=dynamic"]), Err("duplicate debugger option"));
    assert_eq!(intent(&["--nope"]), Err("unsupported option"));
    assert_eq!(intent(&[]), Err("missing declared capability"));
    assert_eq!(
        intent(&["--capability=dynamic", "--debugger", "--debugger-port=7420"]),
        Ok(LaunchIntent::RequestTcpDiagnostics(7420))
    );
}