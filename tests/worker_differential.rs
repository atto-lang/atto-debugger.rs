//! Host-only differential fixture: independent actor-domain jobs, one vs many workers.
use std::sync::{atomic::{AtomicUsize, Ordering}, Mutex};

#[derive(Debug, PartialEq, Eq, Clone)]
struct Outcome { domain: usize, value: u64, cleanup: usize }

fn workload(workers: usize, domains: usize) -> Vec<Outcome> {
    assert!(workers > 0 && domains > 0);
    let cursor = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(domains));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let cursor = &cursor;
            let results = &results;
            scope.spawn(move || loop {
                let domain = cursor.fetch_add(1, Ordering::Relaxed);
                if domain >= domains { break; }
                // Independent deterministic work; no application data shared between domains.
                let value = (0..64).fold(domain as u64, |v, i| v.wrapping_mul(31).wrapping_add(i));
                results.lock().unwrap().push(Outcome { domain, value, cleanup: 1 });
            });
        }
    });
    let mut result = results.into_inner().unwrap();
    result.sort_unstable_by_key(|o| o.domain);
    result
}

fn expected(domains: usize) -> Vec<Outcome> {
    (0..domains).map(|domain| {
        let mut value = domain as u64;
        for i in 0..64 { value = value.wrapping_mul(31).wrapping_add(i); }
        Outcome { domain, value, cleanup: 1 }
    }).collect()
}

fn qualifies(actual: &[Outcome], expected: &[Outcome]) -> bool { actual == expected }

#[test]
fn worker_counts_agree_with_oracle() {
    for domains in [1, 2, 17, 257] {
        let oracle = expected(domains);
        for (domain, value) in [(0, 7996254201273892896u64), (1, 10394846601052370977u64), (16, 9480244450310438960u64), (256, 13293354112149078304u64)] {
            if domain < domains { assert_eq!(oracle[domain].value, value); }
        }
        for workers in [1, 2, 4, 8] {
            let observed = workload(workers, domains);
            assert!(qualifies(&observed, &oracle));
        }
    }
}

#[test]
fn rejects_missing_duplicate_and_wrong_outcomes() {
    let oracle = expected(3);
    let mut observed = oracle.clone();
    observed.pop();
    assert!(!qualifies(&observed, &oracle));
    let mut observed = oracle.clone();
    observed[1] = observed[0].clone();
    assert!(!qualifies(&observed, &oracle));
    let mut observed = oracle.clone();
    observed[1].cleanup = 2;
    assert!(!qualifies(&observed, &oracle));
    let mut observed = oracle.clone();
    observed[1].value ^= 1;
    assert!(!qualifies(&observed, &oracle));
}
