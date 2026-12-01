//! Offline structural check of a proposed controlled guest fixture's declared outcomes.
//! Does not authenticate receipts, execute a compiler, or certify scheduler parity.
use std::io::{BufRead, Read};

#[derive(Debug, PartialEq, Eq)]
struct Receipt {
    build: String,
    artifact: String,
    workers: u8,
    observed: [u64; 4], // result, cleanup count, stale wake effects, live resources
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn decimal(s: &str) -> Result<u64, &'static str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid unsigned decimal");
    }
    s.parse().map_err(|_| "invalid unsigned decimal")
}
fn parse(line: &str) -> Result<Receipt, &'static str> {
    let fields: Vec<_> = line.splitn(10, '\t').collect();
    let [fixture, build, artifact, workers, status, value, cleanup, stale, live] = fields.as_slice() else {
        return Err("invalid receipt field count");
    };
    if *fixture != "scheduler-guest-v0" || !digest(build) || !digest(artifact) || *status != "complete" {
        return Err("invalid fixture identity or incomplete receipt");
    }
    let workers = decimal(workers)?;
    if ![1, 4].contains(&workers) { return Err("expected observed worker count 1 or 4"); }
    Ok(Receipt {
        build: build.to_string(), artifact: artifact.to_string(), workers: workers as u8,
        observed: [decimal(value)?, decimal(cleanup)?, decimal(stale)?, decimal(live)?],
    })
}
pub(crate) fn compare(reader: impl BufRead) -> Result<(), String> {
    let mut text = String::new();
    reader.take(4097).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() > 4096 { return Err("receipt budget exceeded".into()); }
    let mut lines = text.lines();
    let a = parse(lines.next().ok_or("missing first receipt")?)?;
    let b = parse(lines.next().ok_or("missing second receipt")?)?;
    if lines.next().is_some() { return Err("unexpected receipt".into()); }
    if a.build != b.build || a.artifact != b.artifact || a.workers == b.workers {
        return Err("incompatible build, artifact or worker count".into());
    }
    // Fixed independent oracle for the proposed two-actor synthetic fixture.
    if a.observed != [42, 2, 0, 0] || b.observed != [42, 2, 0, 0] {
        return Err("declared outcomes fail fixture oracle".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn receipt(workers: u8) -> String {
        format!("scheduler-guest-v0\t{}\t{}\t{workers}\tcomplete\t42\t2\t0\t0\n",
            "a".repeat(64), "b".repeat(64))
    }
    fn check(s: &str) -> bool { compare(s.as_bytes()).is_ok() }
    #[test]
    fn accepts_only_matching_declared_outcomes() {
        let a = receipt(1);
        let b = receipt(4);
        assert!(check(&(a.clone() + &b)));
        assert!(check(&(b.clone() + &a)));
        assert!(!check(&(a.clone() + &a)));
        assert!(!check(&(a.clone() + &b.replace("complete", "skipped"))));
        assert!(!check(&(a.clone() + &b.replace(&"b".repeat(64), &"c".repeat(64)))));
        for wrong in ["41\t2\t0\t0", "42\t1\t0\t0", "42\t2\t1\t0", "42\t2\t0\t1"] {
            assert!(!check(&(a.clone() + &b.replace("42\t2\t0\t0", wrong))));
        }
        assert!(!check(&(a.clone() + &b + &a)));
        assert!(!check(&"x".repeat(4097)));
    }
}
