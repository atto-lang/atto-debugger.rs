use atto_debugger::compare_guest;

fn row(build: &str, artifact: &str, workers: u8) -> String {
    format!("scheduler-guest-v0\t{build}\t{artifact}\t{workers}\tcomplete\t42\t2\t0\t0\n")
}

#[test]
fn exact_identity_and_worker_matrix() {
    let digests = ["a".repeat(64), "b".repeat(64)];
    for a in &digests {
        for b in &digests {
            for c in &digests {
                for d in &digests {
                    for first in [1, 4] {
                        for second in [1, 4] {
                            let input = row(a, b, first) + &row(c, d, second);
                            assert_eq!(
                                compare_guest(input.as_bytes()).is_ok(),
                                a == c && b == d && first != second,
                                "identity or worker mismatch"
                            );
                        }
                    }
                }
            }
        }
    }
}
