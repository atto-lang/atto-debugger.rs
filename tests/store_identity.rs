#![cfg(feature = "sqlite-store")]
use atto_debugger::{BuildIdentity, Store};

const ROW: &str = include_str!("fixtures/event-v1.tsv");

fn identity() -> BuildIdentity {
    BuildIdentity { build: "a".repeat(64), artifact: "b".repeat(64),
        static_manifest: "c".repeat(64), probe_map: "d".repeat(64) }
}

#[test]
fn exact_identity_binding_and_unknown_stream_are_distinct_from_empty_timeline() {
    let mut store = Store::memory().unwrap();
    store.ingest(ROW.as_bytes()).unwrap();
    let expected = identity();
    let events = store.timeline_for_identity(&expected, "i", "b", "a", 0, None, 10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].sequence, 0);
    for i in 0..4 {
        let mut mismatch = expected.clone();
        match i {
            0 => mismatch.build = "e".repeat(64),
            1 => mismatch.artifact = "e".repeat(64),
            2 => mismatch.static_manifest = "e".repeat(64),
            _ => mismatch.probe_map = "e".repeat(64),
        }
        assert!(store.timeline_for_identity(&mismatch, "i", "b", "a", 0, None, 10).is_err());
    }
    assert!(store.timeline_for_identity(&expected, "i", "missing", "a", 0, None, 10).is_err());
    assert!(store.timeline_for_identity(&expected, "i", "b", "missing", 0, None, 10).unwrap().is_empty());
    assert!(store.timeline_for_identity(&expected, "i", "b", "a", 0, Some(u64::MAX), 10).unwrap().is_empty());
    assert!(store.timeline_for_identity(&expected, "i", "b", "a", 0, None, 0).is_err());
    assert!(store.timeline_for_identity(&expected, "i", "b", "a", 0, None, 1001).is_err());
    // Pruning events does not remove the identity or authorize replay.
    assert_eq!(store.prune_prefix("i", "b", 0, 1).unwrap(), 1);
    assert!(store.timeline_for_identity(&expected, "i", "b", "a", 0, None, 10).unwrap().is_empty());
    assert!(store.ingest(ROW.as_bytes()).is_err());
}
