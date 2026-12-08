//! Host-only synthetic differential fixture. Not compiler/probe or GC evidence.
use atto_debugger::{activation::{Capability, SessionId}, local_activation::{Event, Kind, LocalFixture, Mask, Record}};
use std::{hint::black_box, time::{Duration, Instant}};

const N: usize = 64;
const ITERATIONS: u64 = 200_000;
const TTL: Duration = Duration::from_secs(300);

#[derive(Debug, PartialEq, Eq)]
struct Outcome { sum: u64, steps: u64, cleanup: u64 }
fn workload(mut probe: impl FnMut(u64)) -> Outcome {
    let mut sum = 0u64;
    let mut steps = 0;
    let mut cleanup = 0;
    for i in 0..black_box(ITERATIONS) {
        sum = sum.wrapping_add(black_box(i));
        steps += 1;
        probe(i);
        if i % 1000 == 999 { cleanup += 1; }
    }
    black_box(Outcome { sum, steps, cleanup })
}
fn run(label: &str, probe: impl FnMut(u64)) -> Outcome {
    let start = Instant::now();
    let out = workload(probe);
    let elapsed = start.elapsed();
    println!("mode={label} iterations={} elapsed_ns={}", out.steps, elapsed.as_nanos());
    out
}
fn event(i: u64) -> Event {
    Event { kind: Kind::MailboxPressure, actor: i % 8, incarnation: 1 }
}
fn main() {
    let mut f = LocalFixture::<N>::new(Capability::Dynamic);
    // A local fixture session label is not an authentication credential.
    let g = f.start().unwrap();
    let old = f.attach(g, Mask::ALL, TTL).unwrap();
    f.stop().unwrap();
    assert_eq!(f.take_retirement().unwrap().accounting.retained, 0);

    let expected = Outcome { sum: ITERATIONS * (ITERATIONS - 1) / 2,
        steps: ITERATIONS, cleanup: ITERATIONS / 1000 };
    let baseline = run("no_call_baseline", |_| {});
    assert_eq!(baseline, expected);

    let dormant = run("dormant_record_call", |i| {
        assert_eq!(black_box(f.record(old, event(i))), Record::Disabled);
    });
    assert_eq!(dormant, expected);

    // Measure the advisory disabled check separately from the slower record call.
    // The hint is not an authorization or synchronization mechanism.
    let hint = f.probe_hint();
    let dormant_hint = run("dormant_hint_only", |_| {
        assert!(!black_box(hint.may_record(Kind::MailboxPressure)));
    });
    assert_eq!(dormant_hint, expected);

    let g = f.start().unwrap();
    let id: SessionId = f.attach(g, Mask::ALL, TTL).unwrap();
    let active = run("active_hint_then_full", |i| {
        assert!(black_box(hint.may_record(Kind::MailboxPressure)));
        let expected = if i < N as u64 { Record::Stored } else { Record::Full };
        assert_eq!(black_box(f.record(id, event(i))), expected);
    });
    assert_eq!(active, expected);
    f.stop().unwrap();
    let receipt = f.take_retirement().unwrap();
    assert_eq!(receipt.accounting.retained, N);
    assert_eq!(receipt.accounting.dropped, ITERATIONS - N as u64);
    assert!(!receipt.accounting.loss_saturated);
    let retired = run("disabled_again_record_call", |i| {
        assert_eq!(black_box(f.record(id, event(i))), Record::Disabled);
    });
    assert_eq!(retired, expected);
    assert!(f.observations(id).is_none());
    let retired_hint = run("disabled_again_hint_only", |_| {
        assert!(!black_box(hint.may_record(Kind::MailboxPressure)));
    });
    assert_eq!(retired_hint, expected);
    println!("fixture_outcomes_equal=true retained={} dropped={} scope=synthetic_host_only", N, ITERATIONS-N as u64);
}
