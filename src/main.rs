//! Offline diagnostic event summary. No network, guest control, or payload capture.
mod guest_receipt;
mod thread_trace;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Read};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_EVENTS: usize = 10_000;
const KINDS: &[&str] = &[
    "spawn", "send", "receive", "throw", "raise", "panic_notice",
    "restart", "stop", "cancel", "mailbox_pressure", "scheduler_delay",
];

#[derive(Debug, Default, PartialEq, Eq)]
struct Summary {
    events: usize,
    sequence_gaps: usize,
    streams: usize,
    actors: usize,
    counts: BTreeMap<String, usize>,
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

// Prototype TSV: instance, boot, build digest, sequence, actor, incarnation, event kind.
// A stream belongs to exactly one instance/boot/build. Only observed events are counted.
fn summarize(reader: impl BufRead) -> Result<Summary, String> {
    let mut result = Summary::default();
    let mut last = BTreeMap::<(String, String), (String, u64)>::new();
    let mut actors = BTreeSet::new();
    let mut limited = reader.take(MAX_BYTES + 1);
    let mut line = String::new();
    let mut bytes = 0u64;
    loop {
        line.clear();
        let n = limited.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 { break; }
        bytes += n as u64;
        if bytes > MAX_BYTES || result.events == MAX_EVENTS {
            return Err("input budget exceeded".into());
        }
        let record = line.strip_suffix('\n').unwrap_or(&line);
        let record = record.strip_suffix('\r').unwrap_or(record);
        let fields: Vec<_> = record.splitn(8, '\t').collect();
        let [instance, boot, build, seq, actor, incarnation, kind] = fields.as_slice() else {
            return Err("expected seven TSV fields".into());
        };
        if ![instance, boot, actor].iter().all(|id| valid_id(id))
            || build.len() != 64
            || !build.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !KINDS.contains(kind) {
            return Err("invalid identity or event kind".into());
        }
        if ![seq, incarnation].iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            return Err("invalid unsigned decimal".into());
        }
        let seq = seq.parse::<u64>().map_err(|_| "invalid sequence")?;
        let incarnation = incarnation.parse::<u64>().map_err(|_| "invalid incarnation")?;
        let key = (instance.to_string(), boot.to_string());
        if let Some((old_build, previous)) = last.get(&key) {
            if old_build.as_str() != *build || seq <= *previous {
                return Err("conflicting build or non-increasing sequence".into());
            }
            if seq - previous > 1 { result.sequence_gaps += 1; }
        }
        last.insert(key, (build.to_string(), seq));
        actors.insert((instance.to_string(), boot.to_string(), actor.to_string(), incarnation));
        *result.counts.entry(kind.to_string()).or_default() += 1;
        result.events += 1;
    }
    if result.events == 0 { return Err("empty event capture".into()); }
    result.streams = last.len();
    result.actors = actors.len();
    Ok(result)
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["check-space-turns"] {
        match thread_trace::check(io::stdin().lock()) {
            Ok(n) => println!("declared_completed_turns={n} exclusive_in_observed_trace=true provenance=unverified completeness=unknown guest_parity_certified=false"),
            Err(e) => { eprintln!("invalid trace: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args == ["compare-guest"] {
        match guest_receipt::compare(io::stdin().lock()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn event(instance: &str, boot: &str, seq: u64, incarnation: u64, kind: &str) -> String {
        format!("{instance}\t{boot}\t{}\t{seq}\ta\t{incarnation}\t{kind}\n", "a".repeat(64))
    }
    fn run(s: &str) -> Result<Summary, String> { summarize(s.as_bytes()) }

    #[test]
    fn distinct_streams_and_incarnations() {
        let s = event("s1", "b1", 0, 0, "spawn") + &event("s2", "b1", 0, 0, "spawn")
            + &event("s1", "b1", 2, 1, "restart");
        let result = run(&s).unwrap();
        assert_eq!((result.events, result.streams, result.actors, result.sequence_gaps), (3, 2, 3, 1));
        assert_eq!(result.counts["spawn"], 2);
    }
    #[test]
    fn rejects_duplicates_and_regressions() {
        for seq in [0, 1] {
            assert!(run(&(event("s", "b", 1, 0, "send") + &event("s", "b", seq, 0, "receive"))).is_err());
        }
    }
    #[test]
    fn rejects_build_change_within_boot() {
        let s = event("s", "b", 1, 0, "spawn")
            + &event("s", "b", 2, 0, "stop").replace(&"a".repeat(64), &"b".repeat(64));
        assert!(run(&s).is_err());
    }
    #[test]
    fn rejects_unknown_and_payload_fields() {
        assert!(run(&event("s", "b", 1, 0, "unknown")).is_err());
        assert!(run(&event("s", "b", 1, 0, "send\tpayload")).is_err());
        assert!(run("").is_err());
        assert!(run(&event("s", "b", 1, 0, "send\r")).is_ok());
        assert!(run(&event("s", "b", 1, 0, "send\r\r")).is_err());
        assert!(run(&event("s", "b", 1, 0, "send").replace("\t1\t", "\t+1\t")).is_err());
        assert!(run(&"x".repeat(MAX_BYTES as usize + 1)).is_err());
    }
}
