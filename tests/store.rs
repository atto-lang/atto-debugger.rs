#![cfg(feature = "sqlite-store")]
use atto_debugger::{Store, StoreLimits};
const ROW: &str = include_str!("fixtures/event-v1.tsv");
fn row(boot: &str, seq: u64, actor: &str, inc: u64) -> String {
    let mut fields: Vec<String> = ROW.trim_end_matches('\n').split('\t').map(str::to_owned).collect();
    fields[2]=boot.into(); fields[7]=seq.to_string(); fields[8]=actor.into(); fields[9]=inc.to_string();
    fields.join("\t")+"\n"
}
#[test]
fn append_and_unsigned_order() {
    let mut s=Store::memory().unwrap();
    let input=row("b",0,"a",0)+&row("b",1<<63,"a",0);
    s.ingest(input.as_bytes()).unwrap();
    s.ingest(row("b",u64::MAX,"a",0).as_bytes()).unwrap();
    let events=s.timeline("i","b","a",0,None,1000).unwrap();
    assert_eq!(events.iter().map(|e|e.sequence).collect::<Vec<_>>(),vec![0,1<<63,u64::MAX]);
    assert_eq!(s.timeline("i","b","a",0,Some(1<<63),1).unwrap()[0].sequence,u64::MAX);
    assert!(s.timeline("i","b","a",0,Some(u64::MAX),1).unwrap().is_empty());
    assert!(s.timeline("i","b","a",0,None,1001).is_err());
}
#[test]
fn cross_capture_failure_rolls_back_earlier_rows() {
    let mut s=Store::memory().unwrap();
    s.ingest(ROW.as_bytes()).unwrap();
    let input=row("other",0,"a",0)+ROW;
    assert!(s.ingest(input.as_bytes()).is_err());
    assert!(s.timeline("i","other","a",0,None,10).unwrap().is_empty());
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap().len(),1);
    s.ingest(row("other",0,"a",0).as_bytes()).unwrap();
}
#[test]
fn build_conflict_across_boots_and_actor_isolation() {
    let mut s=Store::memory().unwrap();
    s.ingest(ROW.as_bytes()).unwrap();
    let conflict=row("other",0,"a",0).replace(&"d".repeat(64),&"e".repeat(64));
    assert!(s.ingest(conflict.as_bytes()).is_err());
    s.ingest(row("b",1,"a",1).as_bytes()).unwrap();
    s.ingest(row("b",2,"other",0).as_bytes()).unwrap();
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap().len(),1);
    assert_eq!(s.timeline("i","b","a",1,None,10).unwrap()[0].sequence,1);
}

#[test]
fn quotas_rollback_entire_capture_and_preserve_watermarks() {
    let mut s = Store::memory().unwrap();
    let limits = StoreLimits { builds: 1, streams: 1, events: 2 };
    s.ingest_with_limits(row("b",0,"a",0).as_bytes(), limits).unwrap();
    let input = row("b",1,"a",0) + &row("b",2,"a",0);
    assert!(s.ingest_with_limits(input.as_bytes(), limits).is_err());
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap().len(),1);
    s.ingest_with_limits(row("b",1,"a",0).as_bytes(), limits).unwrap();
    assert!(s.ingest_with_limits(row("other",0,"a",0).as_bytes(), limits).is_err());
    assert!(s.timeline("i","other","a",0,None,10).unwrap().is_empty());
    assert!(s.ingest_with_limits(row("b",2,"a",0).as_bytes(), StoreLimits { events: 0, ..limits }).is_err());
}

#[test]
fn explicit_retention_preserves_sequence_fence_and_other_streams() {
    let mut s = Store::memory().unwrap();
    let input = row("b",0,"a",0) + &row("b",1<<63,"a",0) + &row("other",0,"a",0);
    s.ingest(input.as_bytes()).unwrap();
    assert!(s.prune_prefix("i","b",u64::MAX,0).is_err());
    assert!(s.prune_prefix("i","b",u64::MAX,10_001).is_err());
    assert_eq!(s.prune_prefix("i","b",u64::MAX,1).unwrap(),1);
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap()[0].sequence,1<<63);
    assert_eq!(s.prune_prefix("i","b",u64::MAX,1).unwrap(),1);
    assert!(s.timeline("i","b","a",0,None,10).unwrap().is_empty());
    assert_eq!(s.timeline("i","other","a",0,None,10).unwrap().len(),1);
    assert!(s.ingest(row("b",0,"a",0).as_bytes()).is_err());
    assert!(s.ingest(row("b",1<<63,"a",0).as_bytes()).is_err());
    s.ingest(row("b",u64::MAX,"a",0).as_bytes()).unwrap();
    assert_eq!(s.prune_prefix("i","b",u64::MAX,1).unwrap(),1);
    assert!(s.ingest(row("b",u64::MAX,"a",0).as_bytes()).is_err());
}

#[test]
fn budget_is_atomic_and_cannot_be_relaxed_above_default() {
    let mut s = Store::memory().unwrap();
    s.ingest_with_limit(ROW.as_bytes(),2).unwrap();
    let two = row("other",0,"a",0)+&row("b",1,"a",0);
    assert!(s.ingest_with_limit(two.as_bytes(),2).is_err());
    assert!(s.timeline("i","other","a",0,None,10).unwrap().is_empty());
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap().len(),1);
    s.ingest_with_limit(row("b",1,"a",0).as_bytes(),2).unwrap();
    assert!(s.ingest_with_limit(row("b",2,"a",0).as_bytes(),2).is_err());
    assert!(s.ingest_with_limit(row("b",2,"a",0).as_bytes(),1).is_err());
    assert!(s.ingest_with_limit(row("b",2,"a",0).as_bytes(),100001).is_err());
    assert!(s.ingest_with_limit(row("b",2,"a",0).as_bytes(),0).is_err());
    assert!(s.timeline("i","b",&"a".repeat(129),0,None,10).is_err());
}

#[test]
fn unified_limits_cannot_exceed_main_event_cap() {
    let mut s = Store::memory().unwrap();
    for limits in [
        StoreLimits { events: 100_001, ..StoreLimits::default() },
        StoreLimits { builds: 10_001, ..StoreLimits::default() },
        StoreLimits { streams: 100_001, ..StoreLimits::default() },
    ] {
        assert!(s.ingest_with_limits(ROW.as_bytes(), limits).is_err());
    }
    assert!(s.prune_prefix("i", &"b".repeat(129), 0, 1).is_err());
    s.ingest(ROW.as_bytes()).unwrap();
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap().len(),1);
}

#[test]
fn event_quota_preflight_rejects_without_advancing_any_stream() {
    let mut s = Store::memory().unwrap();
    let limits = StoreLimits { builds: 2, streams: 2, events: 1 };
    let input = row("b",0,"a",0) + &row("other",0,"a",0);
    assert!(s.ingest_with_limits(input.as_bytes(), limits).is_err());
    assert!(s.timeline("i","b","a",0,None,10).unwrap().is_empty());
    s.ingest_with_limits(row("b",0,"a",0).as_bytes(), limits).unwrap();
    assert!(s.ingest_with_limits(row("b",1,"a",0).as_bytes(), limits).is_err());
    assert_eq!(s.prune_prefix("i","b",0,1).unwrap(),1);
    s.ingest_with_limits(row("b",1,"a",0).as_bytes(), limits).unwrap();
    assert_eq!(s.timeline("i","b","a",0,None,10).unwrap()[0].sequence,1);
}

#[test]
fn retention_receipt_reports_actual_sparse_bounds_and_watermark() {
    use atto_debugger::RetentionReceipt;
    let mut s = Store::memory().unwrap();
    let input = row("b",0,"a",0) + &row("b",2,"a",0) +
        &row("b",u64::MAX,"a",0) + &row("other",0,"a",0);
    s.ingest(input.as_bytes()).unwrap();
    assert_eq!(s.prune_prefix_with_receipt("i","b",u64::MAX,2).unwrap(),
        RetentionReceipt { removed: 2, first_removed: Some(0), last_removed: Some(2),
            stream_high_watermark: Some(u64::MAX) });
    assert_eq!(s.prune_prefix_with_receipt("i","b",2,2).unwrap(),
        RetentionReceipt { removed: 0, first_removed: None, last_removed: None,
            stream_high_watermark: Some(u64::MAX) });
    assert_eq!(s.prune_prefix_with_receipt("i","missing",u64::MAX,2).unwrap(),
        RetentionReceipt { removed: 0, first_removed: None, last_removed: None,
            stream_high_watermark: None });
    assert_eq!(s.prune_prefix_with_receipt("i","b",u64::MAX,1).unwrap(),
        RetentionReceipt { removed: 1, first_removed: Some(u64::MAX),
            last_removed: Some(u64::MAX), stream_high_watermark: Some(u64::MAX) });
    assert!(s.ingest(row("b",u64::MAX,"a",0).as_bytes()).is_err());
    assert_eq!(s.timeline("i","other","a",0,None,10).unwrap().len(),1);
}

/// A store that was made before a kind of event opens, and refuses only that one.
#[test]
fn an_older_store_takes_everything_but_newer_kinds() {
    for (newer, kind) in [(",'catch','suspend','resume'", "catch"), (",'suspend','resume'", "suspend")] {
        older_store(newer, kind);
    }
}
fn older_store(newer: &str, kind: &str) {
    let dir = std::env::temp_dir().join(format!("atto-old-store-{kind}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("events.sqlite");
    let schema = include_str!("../src/schema.sql");
    let older = schema.replace(newer, "");
    assert_ne!(schema, older);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(&older).unwrap();
    drop(conn);
    let caught = row("b",1,"a",0).replace("\tspawn\t", &format!("\t{kind}\t"));
    assert!(caught.contains(kind));
    let mut old = Store::open(&path).unwrap();
    old.ingest(row("b",0,"a",0).as_bytes()).unwrap();
    assert!(old.ingest(caught.as_bytes()).is_err());
    assert_eq!(old.timeline("i","b","a",0,None,10).unwrap().len(), 1);
    // The explicit migration keeps its rows, and what it takes stays the same.
    old.migrate_retention_ledger().unwrap();
    assert_eq!(old.timeline("i","b","a",0,None,10).unwrap().len(), 1);
    assert!(old.ingest(caught.as_bytes()).is_err());
    drop(old);
    assert_eq!(Store::open_read_only(&path).unwrap().timeline("i","b","a",0,None,10).unwrap().len(), 1);
    let mut new = Store::memory().unwrap();
    new.ingest((row("b",0,"a",0)+&caught).as_bytes()).unwrap();
    assert_eq!(new.timeline("i","b","a",0,None,10).unwrap()[1].kind, kind);
    std::fs::remove_dir_all(&dir).unwrap();
}
