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

#[test]
fn malformed_receipt_fields_never_qualify() {
    let build = "a".repeat(64);
    let artifact = "b".repeat(64);
    let first = row(&build, &artifact, 1);
    let second = row(&build, &artifact, 4);
    assert!(compare_guest((first.clone() + &second).as_bytes()).is_ok());

    for invalid in ["", "+42", "-1", "42.0", " 42", "18446744073709551616", "４２"] {
        let bad = second.replace("\t42\t", &format!("\t{invalid}\t"));
        assert!(compare_guest((first.clone() + &bad).as_bytes()).is_err(), "{invalid:?}");
    }
    for invalid in ["A".repeat(64), "g".repeat(64), "a".repeat(63), "a".repeat(65)] {
        let bad = second.replace(&build, &invalid);
        assert!(compare_guest((first.clone() + &bad).as_bytes()).is_err());
    }
    let extra = second.trim_end().to_string() + "\textra\n";
    assert!(compare_guest((first.clone() + &extra).as_bytes()).is_err());

    let mut invalid_utf8 = (first + &second).into_bytes();
    invalid_utf8.push(0xff);
    assert!(compare_guest(invalid_utf8.as_slice()).is_err());
}
