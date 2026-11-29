//! Offline CLI adapter. All parsing lives in the shared library.
use atto_debugger::{summarize, compare_guest, check_space_turns, launch_intent, summarize_v1};
use std::io;

const HELP: &str = "AttoDebugger (offline diagnostic analysis)\n\nCommands:\n  summarize < capture.tsv\n  summarize-v1 < capture.tsv\n  compare-guest < receipts.tsv\n  check-space-turns < turns.tsv\n  plan-launch --capability=dynamic [--debugger]\n\nNo live attachment or listener is implemented.\n";

fn main() {
    let args = match std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("invalid command arguments: expected UTF-8");
            std::process::exit(2);
        }
    };
    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        print!("{HELP}");
        return;
    }
    if args == ["--version"] || args == ["-V"] {
        println!("atto-debugger {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.first().map(String::as_str) == Some("plan-launch") {
        match launch_intent(&args[1..]) {
            Ok(intent) => println!("intent={intent:?} capability=declared_only listener_started=false authorization=unverified"),
            Err(e) => { eprintln!("invalid launch options: {e}"); std::process::exit(1); }
        }
        return;
    }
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
    if args == ["summarize-v1"] {
        match summarize_v1(io::stdin().lock()) {
            Ok(s) => println!("events={} streams={} actor_incarnations={} sequence_gap_intervals={} declared_builds={} declared_site_observations={} provenance=unverified completeness=unknown site_resolution=unverified",
                s.events, s.streams, s.actor_incarnations, s.gap_intervals, s.builds, s.site_observations),
            Err(e) => { eprintln!("invalid v1 capture: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args != ["summarize"] {
        eprintln!("usage: atto-debugger summarize < capture.tsv | atto-debugger summarize-v1 < capture.tsv | atto-debugger compare-guest < receipts.tsv | atto-debugger check-space-turns < turns.tsv | atto-debugger plan-launch --capability=dynamic [--debugger]");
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

