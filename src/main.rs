//! Offline CLI adapter. All parsing lives in the shared library.
use atto_debugger::{summarize, compare_guest, check_space_turns};
use std::io;

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["check-space-turns"] {
        match check_space_turns(io::stdin().lock()) {
            Ok(n) => println!("declared_completed_turns={n} exclusive_in_observed_trace=true provenance=unverified completeness=unknown guest_parity_certified=false"),
            Err(e) => { eprintln!("invalid trace: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args == ["compare-guest"] {
        match compare_guest(io::stdin().lock()) {
            Ok(()) => println!("declared_outcomes_match=true provenance=unverified guest_parity_certified=false"),
            Err(e) => { eprintln!("invalid receipt: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args != ["summarize"] {
        eprintln!("usage: atto-debugger summarize < capture.tsv | atto-debugger compare-guest < receipts.tsv | atto-debugger check-space-turns < turns.tsv");
        std::process::exit(2);
    }
    match summarize(io::stdin().lock()) {
        Ok(s) => {
            println!("events={} streams={} actor_incarnations={} sequence_gap_intervals={}",
                s.events, s.streams, s.actors, s.sequence_gaps);
            for (kind, count) in s.counts { println!("{kind}={count}"); }
            println!("evidence=observed_only completeness=unknown provenance=unverified");
        }
        Err(e) => { eprintln!("invalid capture: {e}"); std::process::exit(1); }
    }
}

