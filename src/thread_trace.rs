//! Offline structural checker for declared guest-space execution intervals.
//! Does not authenticate observations or establish complete runtime coverage.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

fn id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 &&
        s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn decimal(s: &str) -> Result<u64, &'static str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err("invalid ordinal"); }
    s.parse().map_err(|_| "invalid ordinal")
}

pub(crate) fn check(reader: impl BufRead) -> Result<usize, String> {
    let mut text = String::new();
    reader.take(1_048_577).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() > 1_048_576 { return Err("input budget exceeded".into()); }
    let mut identity = None;
    let mut sequence: Option<u64> = None;
    let mut active = BTreeMap::<&str, (&str, &str)>::new();
    let mut active_threads = BTreeSet::<&str>::new();
    let mut used_turns = BTreeSet::<(&str, &str)>::new();
    let mut completed = 0;
    for (i, line) in text.lines().enumerate() {
        if i >= 10_000 { return Err("event budget exceeded".into()); }
        let fields: Vec<_> = line.splitn(9, '\t').collect();
        let [version, run, build, ordinal, space, thread, turn, action] = fields.as_slice() else {
            return Err("wrong field count".into());
        };
        if *version != "space-turn-v1" || !digest(build) ||
            ![run, space, thread, turn].iter().all(|s| id(s)) {
            return Err("invalid identity".into());
        }
        let current = (*run, *build);
        if *identity.get_or_insert(current) != current { return Err("mixed run identity".into()); }
        let seq = decimal(ordinal)?;
        if match sequence { None => seq != 0, Some(p) => p.checked_add(1) != Some(seq) } {
            return Err("missing or reordered ordinal".into());
        }
        sequence = Some(seq);
        match *action {
            "enter" => {
                if active.contains_key(*space) { return Err("overlapping turns in memory space".into()); }
                if active_threads.contains(*thread) { return Err("overlapping flat turns on one thread".into()); }
                if !used_turns.insert((*space, *turn)) { return Err("reused turn identity".into()); }
                active.insert(*space, (*thread, *turn));
                active_threads.insert(*thread);
            }
            "exit" => {
                if active.get(*space).copied() != Some((*thread, *turn)) {
                    return Err("unmatched exit".into());
                }
                active.remove(*space);
                active_threads.remove(*thread);
                completed += 1;
            }
            _ => return Err("invalid event action".into()),
        }
    }
    if completed == 0 || !active.is_empty() { return Err("empty or unfinished capture".into()); }
    Ok(completed)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(n: u64, space: &str, thread: &str, turn: &str, action: &str) -> String {
        format!("space-turn-v1\trun\t{}\t{n}\t{space}\t{thread}\t{turn}\t{action}\n", "a".repeat(64))
    }
    fn run(rows: &[String]) -> Result<usize, String> { check(rows.concat().as_bytes()) }
    #[test]
    fn independent_spaces_and_sequential_migration() {
        assert_eq!(run(&[row(0,"a","t1","x","enter"),row(1,"b","t2","x","enter"),
            row(2,"a","t1","x","exit"),row(3,"a","t3","y","enter"),
            row(4,"b","t2","x","exit"),row(5,"a","t3","y","exit")]).unwrap(),3);
    }
    #[test]
    fn rejects_overlap_gap_duplicate_and_unfinished() {
        for rows in [
            vec![row(0,"a","t1","x","enter"),row(1,"a","t2","y","enter")],
            vec![row(0,"a","t1","x","enter"),row(1,"b","t1","y","enter")],
            vec![row(0,"a","t1","x","enter"),row(2,"a","t1","x","exit")],
            vec![row(0,"a","t1","x","enter"),row(1,"a","t2","x","exit")],
            vec![row(0,"a","t1","x","enter")],
            vec![row(0,"a","t1","x","enter"),row(1,"a","t1","x","exit"),row(2,"a","t2","x","enter")],
            vec![row(0,"a","t1","x","enter"),row(1,"a","t1","x","exit").replace("\trun\t","\tother\t")],
        ] { assert!(run(&rows).is_err()); }
        assert!(check("".as_bytes()).is_err());
        assert!(check("x".repeat(1_048_577).as_bytes()).is_err());
    }
}
