#![cfg(feature = "sqlite-store")]
use atto_debugger::{RetentionAccounting, Store, StoreLimits};

const ROW: &str = include_str!("fixtures/event-v1.tsv");
fn row(boot: &str, seq: u64) -> String {
    let mut fields: Vec<String> = ROW.trim_end_matches('\n').split('\t').map(str::to_owned).collect();
    fields[2] = boot.into();
    fields[7] = seq.to_string();
    fields.join("\t") + "\n"
}

#[test]
fn explicit_migration_and_post_baseline_accounting() {
    let mut s = Store::memory().unwrap();
    s.ingest((row("b",0)+&row("b",2)).as_bytes()).unwrap();
    s.prune_prefix("i","b",0,1).unwrap();
    assert!(s.retention_accounting("i","b").is_err());
    s.migrate_retention_ledger().unwrap();
    assert!(s.migrate_retention_ledger().is_err());
    assert_eq!(s.retention_accounting("i","b").unwrap(),
        Some(RetentionAccounting { baseline:1, added:0, removed:0, retained:1 }));
    assert_eq!(s.retention_accounting("i","missing").unwrap(),None);
    s.ingest((row("b",u64::MAX)+&row("other",0)).as_bytes()).unwrap();
    assert_eq!(s.prune_prefix("i","b",u64::MAX,2).unwrap(),2);
    assert_eq!(s.retention_accounting("i","b").unwrap(),
        Some(RetentionAccounting { baseline:1, added:1, removed:2, retained:0 }));
    assert_eq!(s.retention_accounting("i","other").unwrap(),
        Some(RetentionAccounting { baseline:0, added:1, removed:0, retained:1 }));
    assert!(s.ingest(row("b",u64::MAX).as_bytes()).is_err());
    assert!(s.ingest_with_limits(row("third",0).as_bytes(),
        StoreLimits { builds:1, streams:2, events:10 }).is_err());
    assert_eq!(s.retention_accounting("i","third").unwrap(),None);
    assert_eq!(s.retention_accounting("i","b").unwrap().unwrap().removed,2);
}

#[test]
fn failed_batch_rolls_back_ledger_updates() {
    let mut s=Store::memory().unwrap();
    s.ingest(row("b",0).as_bytes()).unwrap();
    s.migrate_retention_ledger().unwrap();
    let before=s.retention_accounting("i","b").unwrap();
    let batch=row("new",0)+&row("b",0);
    assert!(s.ingest(batch.as_bytes()).is_err());
    assert_eq!(s.retention_accounting("i","new").unwrap(),None);
    assert_eq!(s.retention_accounting("i","b").unwrap(),before);
    s.ingest(row("b",1).as_bytes()).unwrap();
    assert_eq!(s.retention_accounting("i","b").unwrap().unwrap().added,1);
}
