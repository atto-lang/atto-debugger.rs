//! Offline byte equality checks only; not authentication or compiler attestation.
use crate::{BuildIdentity, DeclaredSiteMap, SiteKey, SiteMatch};
use sha2::{Digest, Sha256};

const ARTIFACT_LIMIT: usize = 64 * 1024 * 1024;
const MANIFEST_LIMIT: usize = 16 * 1024 * 1024;
const MAP_LIMIT: usize = 1024 * 1024;
const SITE_LIMIT: usize = 10_000;
const HEADER: &str = "atto-debug-probe-map-v0";

/// A map derived from digest-matching bytes, not from a separate caller-supplied
/// list. This does not establish that the artifact was run, that its manifest
/// is genuine, or that the declared semantic site belongs to AttoIndex.
pub struct ByteMatchedSiteMap {
    map: DeclaredSiteMap,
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
        if lines.next() != Some(HEADER) { return Err("invalid map header"); }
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
        Ok(Self { map })
    }

    /// Candidate lookup remains unverified for compiler provenance and site membership.
    pub fn correlate(&self, observed: &BuildIdentity, ordinal: Option<u64>)
        -> Result<SiteMatch<'_>, &'static str> {
        self.map.correlate(observed, ordinal)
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
}
