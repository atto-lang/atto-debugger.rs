//! Offline byte equality checks only; not authentication or compiler attestation.
use crate::{BuildIdentity, DeclaredSiteMap, SiteKey, SiteMatch};
use sha2::{Digest, Sha256};

const ARTIFACT_LIMIT: usize = 64 * 1024 * 1024;
const MANIFEST_LIMIT: usize = 16 * 1024 * 1024;
const MAP_LIMIT: usize = 1024 * 1024;
const SITE_LIMIT: usize = 10_000;
const HEADER: &str = "atto-debug-probe-map-v0";
const PINNED_HEADER: &str = "atto-debug-probe-map-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexPins { manifest: String, facts: String, config: String }

/// A request for the local AttoIndex site_membership API. Not a membership result.
#[derive(Debug, PartialEq, Eq)]
pub struct IndexLookup<'a> {
    pub manifest: &'a str,
    pub facts: &'a str,
    pub config: &'a str,
    pub site: &'a SiteKey,
}

#[derive(Debug, PartialEq, Eq)]
pub enum IndexLookupState<'a> {
    NoOrdinal,
    Unmapped,
    MissingSnapshotPins,
    Request(IndexLookup<'a>),
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A map derived from digest-matching bytes, not from a separate caller-supplied
/// list. This does not establish that the artifact was run, that its manifest
/// is genuine, or that the declared semantic site belongs to AttoIndex.
pub struct ByteMatchedSiteMap {
    map: DeclaredSiteMap,
    pins: Option<IndexPins>,
}

fn check(bytes: &[u8], expected: &str, limit: usize) -> Result<(), &'static str> {
    if bytes.is_empty() || bytes.len() > limit {
        return Err("artifact input outside byte budget");
    }
    if format!("{:x}", Sha256::digest(bytes)) != expected {
        return Err("artifact digest mismatch");
    }
    Ok(())
}

impl ByteMatchedSiteMap {
    /// Accept already bounded, caller-owned bytes. No filesystem or network I/O.
    /// Build ID is still declared; only the other three digests are checked.
    pub fn from_bytes(identity: BuildIdentity, artifact: &[u8], manifest: &[u8],
        map_bytes: &[u8]) -> Result<Self, &'static str> {
        check(artifact, &identity.artifact, ARTIFACT_LIMIT)?;
        check(manifest, &identity.static_manifest, MANIFEST_LIMIT)?;
        check(map_bytes, &identity.probe_map, MAP_LIMIT)?;
        let text = std::str::from_utf8(map_bytes).map_err(|_| "invalid map UTF-8")?;
        let mut lines = text.lines();
        let header = lines.next().ok_or("missing map header")?;
        let pins = if header == HEADER {
            None
        } else {
            let fields: Vec<_> = header.split('\t').collect();
            let [version, build, artifact, manifest, facts, config] = fields.as_slice() else {
                return Err("invalid pinned map header");
            };
            if *version != PINNED_HEADER || *build != identity.build.as_str() ||
                *artifact != identity.artifact.as_str() || *manifest != identity.static_manifest.as_str() ||
                !digest(facts) || !digest(config) {
                return Err("invalid pinned map identity");
            }
            Some(IndexPins { manifest: (*manifest).into(), facts: (*facts).into(), config: (*config).into() })
        };
        let mut entries = Vec::new();
        for line in lines {
            if entries.len() == SITE_LIMIT { return Err("map row budget exceeded"); }
            let mut fields = line.split('\t');
            let ordinal = fields.next().ok_or("missing probe ordinal")?;
            let unit = fields.next().ok_or("missing unit")?;
            let local_id = fields.next().ok_or("missing site ID")?;
            if fields.next().is_some() || ordinal.is_empty() ||
                !ordinal.bytes().all(|b| b.is_ascii_digit()) ||
                (ordinal.len() > 1 && ordinal.starts_with('0')) {
                return Err("invalid map row");
            }
            let n = ordinal.parse::<u64>().map_err(|_| "probe ordinal overflow")?;
            entries.push((n, SiteKey { unit: unit.into(), local_id: local_id.into() }));
        }
        let map = DeclaredSiteMap::new(identity, &entries)?;
        Ok(Self { map, pins })
    }

    /// Candidate lookup remains unverified for compiler provenance and site membership.
    pub fn correlate(&self, observed: &BuildIdentity, ordinal: Option<u64>)
        -> Result<SiteMatch<'_>, &'static str> {
        self.map.correlate(observed, ordinal)
    }

    /// Build an exact snapshot lookup request from the checked map bytes only.
    /// This does not contact an index or establish membership or authorization.
    pub fn index_lookup(&self, observed: &BuildIdentity, ordinal: Option<u64>)
        -> Result<IndexLookupState<'_>, &'static str> {
        Ok(match self.map.correlate(observed, ordinal)? {
            SiteMatch::NoOrdinal => IndexLookupState::NoOrdinal,
            SiteMatch::Unmapped => IndexLookupState::Unmapped,
            SiteMatch::DeclaredCandidate(site) => match &self.pins {
                None => IndexLookupState::MissingSnapshotPins,
                Some(pins) => IndexLookupState::Request(IndexLookup {
                    manifest: &pins.manifest, facts: &pins.facts, config: &pins.config, site,
                }),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ARTIFACT: &[u8] = b"abc";
    const MANIFEST: &[u8] = b"synthetic manifest";
    const MAP: &[u8] = b"atto-debug-probe-map-v0\n0\ta.atto\tf/0/site/0\n";
    fn hash(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }
    fn identity(map: &[u8]) -> BuildIdentity {
        BuildIdentity {
            build: "a".repeat(64),
            artifact: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            static_manifest: hash(MANIFEST),
            probe_map: hash(map),
        }
    }
    #[test]
    fn binds_bytes_and_rejects_each_changed_input() {
        let id = identity(MAP);
        let m = ByteMatchedSiteMap::from_bytes(id.clone(), ARTIFACT, MANIFEST, MAP).unwrap();
        assert_eq!(m.correlate(&id, Some(0)), Ok(SiteMatch::DeclaredCandidate(
            &SiteKey { unit: "a.atto".into(), local_id: "f/0/site/0".into() })));
        assert_eq!(m.correlate(&id, Some(1)), Ok(SiteMatch::Unmapped));
        assert!(ByteMatchedSiteMap::from_bytes(id.clone(), b"abd", MANIFEST, MAP).is_err());
        assert!(ByteMatchedSiteMap::from_bytes(id.clone(), ARTIFACT, b"changed", MAP).is_err());
        assert!(ByteMatchedSiteMap::from_bytes(id.clone(), ARTIFACT, MANIFEST, b"changed").is_err());
        let mut other = id.clone();
        other.build = "e".repeat(64);
        assert!(m.correlate(&other, Some(0)).is_err());
        assert!(check(b"abc", &id.artifact, 2).is_err());
        assert!(check(b"", &hash(b""), 2).is_err());
    }
    #[test]
    fn matching_digest_does_not_excuse_bad_map_grammar() {
        for map in [
            b"bad header\n".as_slice(),
            b"atto-debug-probe-map-v0\n00\ta.atto\tf/0/site/0\n",
            b"atto-debug-probe-map-v0\n0\ta.atto\tf/0/site/0\textra\n",
            b"atto-debug-probe-map-v0\n0\ta.atto\tf/0/site/0\n0\tb.atto\tf/0/site/0\n",
            b"atto-debug-probe-map-v0\n0\ta.atto\tf/0/site/0\r\r\n",
            b"atto-debug-probe-map-v0\n\xff",
        ] {
            assert!(ByteMatchedSiteMap::from_bytes(identity(map), ARTIFACT, MANIFEST, map).is_err());
        }
    }
    #[test]
    fn pinned_map_lookup_requests_are_derived_from_checked_bytes() {
        let legacy = ByteMatchedSiteMap::from_bytes(identity(MAP), ARTIFACT, MANIFEST, MAP).unwrap();
        assert_eq!(legacy.index_lookup(&identity(MAP), Some(0)), Ok(IndexLookupState::MissingSnapshotPins));
        let base = identity(MAP);
        let facts = "f".repeat(64);
        let config = "e".repeat(64);
        let map = format!("{PINNED_HEADER}\t{}\t{}\t{}\t{facts}\t{config}\n0\ta.atto\tf/0/site/0\n",
            base.build, base.artifact, base.static_manifest);
        let id = identity(map.as_bytes());
        let pinned = ByteMatchedSiteMap::from_bytes(id.clone(), ARTIFACT, MANIFEST, map.as_bytes()).unwrap();
        let IndexLookupState::Request(request) = pinned.index_lookup(&id, Some(0)).unwrap() else { panic!("expected request"); };
        assert_eq!(request.manifest, id.static_manifest);
        assert_eq!(request.facts, facts);
        assert_eq!(request.config, config);
        assert_eq!(request.site.unit, "a.atto");
        assert_eq!(request.site.local_id, "f/0/site/0");
        assert_eq!(pinned.index_lookup(&id, None), Ok(IndexLookupState::NoOrdinal));
        assert_eq!(pinned.index_lookup(&id, Some(1)), Ok(IndexLookupState::Unmapped));
        let mut other = id.clone();
        other.build = "b".repeat(64);
        assert!(pinned.index_lookup(&other, None).is_err());
        assert!(ByteMatchedSiteMap::from_bytes(other, ARTIFACT, MANIFEST, map.as_bytes()).is_err());
        let changed = map.replace(&facts, &"0".repeat(64));
        assert!(ByteMatchedSiteMap::from_bytes(id.clone(), ARTIFACT, MANIFEST, changed.as_bytes()).is_err());
        // A self-consistent new declaration is not authentication. Its new
        // fact pin must still be checked against a real local index snapshot.
        let changed_id = identity(changed.as_bytes());
        let changed_map = ByteMatchedSiteMap::from_bytes(changed_id.clone(), ARTIFACT, MANIFEST, changed.as_bytes()).unwrap();
        let IndexLookupState::Request(changed_request) = changed_map.index_lookup(&changed_id, Some(0)).unwrap() else { panic!("expected request"); };
        assert_eq!(changed_request.facts, "0".repeat(64));
        assert!(changed_map.index_lookup(&id, Some(0)).is_err());
        let bad = map.replace(&config, "bad");
        assert!(ByteMatchedSiteMap::from_bytes(identity(bad.as_bytes()), ARTIFACT, MANIFEST, bad.as_bytes()).is_err());
    }

}
