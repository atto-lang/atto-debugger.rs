//! Local two-crate integration fixture. Synthetic input, no guest execution.
use atto_debugger::{BuildIdentity, ByteMatchedSiteMap, IndexLookupState};
use atto_index::{
    dependency_store::{capture_site_snapshot, site_membership},
    facts,
    ingest::{apply_refresh_with_identity, PreparedUnit},
    store::Store,
    update::hex_sha256,
};

fn fixture(site: &str) -> Store {
    let mut unit = facts::parse(include_str!(concat!(env!("ATTO_INDEX_CHECKOUT"), "/tests/fixtures/pay.jsonl"))).unwrap();
    let record = unit.records.iter_mut().find(|v| v["kind"] == "site").unwrap();
    record["id"] = site.into();
    let source = include_str!(concat!(env!("ATTO_INDEX_CHECKOUT"), "/tests/fixtures/src/pay.atto")).to_owned();
    let prepared = PreparedUnit { unit, size: source.len() as i64, source, mtime_ns: 1 };
    let mut store = Store::open_memory().unwrap();
    apply_refresh_with_identity(&mut store, 0, &[prepared], &[], Some("config")).unwrap();
    store
}

#[test]
fn byte_matched_map_to_real_index_membership_api() {
    let first = fixture("calculate_tax/1/site/0");
    let second = fixture("calculate_tax/1/site/1");
    let pins = capture_site_snapshot(&first).unwrap();
    let different = capture_site_snapshot(&second).unwrap();
    assert_eq!(pins.manifest_sha256, different.manifest_sha256);
    assert_ne!(pins.facts_sha256, different.facts_sha256);
    let artifact = b"synthetic artifact bytes; not an executable";
    let build = "a".repeat(64);
    let artifact_sha256 = hex_sha256(artifact);
    let map = format!(
        "atto-debug-probe-map-v1\t{build}\t{artifact_sha256}\t{}\t{}\t{}\n0\tsrc/pay.atto\tcalculate_tax/1/site/0\n1\tsrc/pay.atto\tcalculate_tax/1/site/1\n",
        pins.manifest_sha256, pins.facts_sha256, pins.config_sha256,
    );
    let id = BuildIdentity { build, artifact: artifact_sha256,
        static_manifest: pins.manifest_sha256.clone(), probe_map: hex_sha256(map.as_bytes()) };
    let matched = ByteMatchedSiteMap::from_bytes(id.clone(), artifact, &pins.manifest_bytes, map.as_bytes()).unwrap();
    let lookup = |store: &Store, ordinal| {
        let IndexLookupState::Request(r) = matched.index_lookup(&id, Some(ordinal)).unwrap() else { panic!("expected request"); };
        site_membership(store, r.manifest, r.facts, r.config, &r.site.unit, &r.site.local_id)
    };
    assert_eq!(lookup(&first, 0), Ok(true));
    assert_eq!(lookup(&first, 1), Ok(false));
    assert!(lookup(&second, 0).is_err());
    assert_eq!(matched.index_lookup(&id, None), Ok(IndexLookupState::NoOrdinal));
    assert_eq!(matched.index_lookup(&id, Some(2)), Ok(IndexLookupState::Unmapped));
}
