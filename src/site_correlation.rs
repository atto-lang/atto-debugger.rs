//! Offline declared probe-to-index correlation. No artifact hashing, source
//! lookup, runtime attachment or authority; a match is a candidate only.
use crate::BuildIdentity;
use std::collections::BTreeMap;

const MAX_SITES: usize = 10_000;
const MAX_KEY_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteKey {
    pub unit: String,
    pub local_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteMatch<'a> {
    NoOrdinal,
    Unmapped,
    DeclaredCandidate(&'a SiteKey),
}

pub struct DeclaredSiteMap {
    identity: BuildIdentity,
    entries: BTreeMap<u64, SiteKey>,
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn key_part(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_KEY_BYTES && !s.contains("::")
        && !s.chars().any(char::is_control)
}
fn valid_key(key: &SiteKey) -> bool {
    // Match AttoIndex's canonical workspace-relative unit path rule.
    // The unit is an identity only, not a filesystem path to open.
    if !key_part(&key.unit) || !key_part(&key.local_id)
        || key.unit.contains(':') || key.unit.contains('\\')
        || key.unit.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return false;
    }
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit())
        && (s.len() == 1 || !s.starts_with('0'))
        && s.parse::<u64>().is_ok();
    // A statement, or a function: `<name>/<arity>`, with `~<n>` if it is overloaded.
    if let Some((function, ordinal)) = key.local_id.rsplit_once("/site/") {
        return !function.is_empty() && number(ordinal);
    }
    let Some((name, arity)) = key.local_id.split_once('/') else { return false; };
    !name.is_empty() && arity.split_once('~').map_or(number(arity), |(arity, n)| number(arity) && number(n))
}

impl DeclaredSiteMap {
    /// Input must be a bounded caller-owned declaration. Multiple probe
    /// ordinals may refer to the same semantic site, never the reverse.
    pub fn new(identity: BuildIdentity, entries: &[(u64, SiteKey)]) -> Result<Self, &'static str> {
        if ![&identity.build, &identity.artifact, &identity.static_manifest, &identity.probe_map]
            .iter().all(|s| digest(s)) {
            return Err("invalid declared map identity");
        }
        if entries.len() > MAX_SITES { return Err("site map budget exceeded"); }
        let mut map = BTreeMap::new();
        for (ordinal, key) in entries {
            if !valid_key(key) { return Err("invalid unit-qualified site declaration"); }
            if map.insert(*ordinal, key.clone()).is_some() {
                return Err("duplicate probe ordinal");
            }
        }
        Ok(Self { identity, entries: map })
    }

    /// Check identity before any lookup, including observations with no ordinal.
    /// Unknown and missing ordinals must not be silently resolved.
    pub fn correlate(&self, observed: &BuildIdentity, ordinal: Option<u64>)
        -> Result<SiteMatch<'_>, &'static str> {
        if observed != &self.identity { return Err("declared map identity mismatch"); }
        Ok(match ordinal {
            None => SiteMatch::NoOrdinal,
            Some(n) => match self.entries.get(&n) {
                None => SiteMatch::Unmapped,
                Some(key) => SiteMatch::DeclaredCandidate(key),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn identity() -> BuildIdentity {
        BuildIdentity { build: "a".repeat(64), artifact: "b".repeat(64),
            static_manifest: "c".repeat(64), probe_map: "d".repeat(64) }
    }
    fn key(unit: &str, local_id: &str) -> SiteKey {
        SiteKey { unit: unit.into(), local_id: local_id.into() }
    }
    #[test]
    fn exact_identity_and_qualified_site_candidates() {
        let id = identity();
        let a = key("a.atto", "f/0/site/0");
        let b = key("b.atto", "f/0/site/0");
        let map = DeclaredSiteMap::new(id.clone(), &[(0, a.clone()), (1, b.clone()), (2, a.clone())]).unwrap();
        assert_eq!(map.correlate(&id, Some(0)), Ok(SiteMatch::DeclaredCandidate(&a)));
        assert_eq!(map.correlate(&id, Some(1)), Ok(SiteMatch::DeclaredCandidate(&b)));
        assert_eq!(map.correlate(&id, Some(2)), Ok(SiteMatch::DeclaredCandidate(&a)));
        assert_eq!(map.correlate(&id, None), Ok(SiteMatch::NoOrdinal));
        assert_eq!(map.correlate(&id, Some(u64::MAX)), Ok(SiteMatch::Unmapped));
        for field in 0..4 {
            let mut mismatch = id.clone();
            match field {
                0 => mismatch.build = "e".repeat(64),
                1 => mismatch.artifact = "e".repeat(64),
                2 => mismatch.static_manifest = "e".repeat(64),
                _ => mismatch.probe_map = "e".repeat(64),
            }
            for ordinal in [None, Some(0), Some(u64::MAX)] {
                assert!(map.correlate(&mismatch, ordinal).is_err());
            }
        }
    }
    #[test]
    fn invalid_map_and_key_boundaries() {
        let id = identity();
        let a = key("a.atto", "f/0/site/0");
        assert!(DeclaredSiteMap::new(id.clone(), &[(0, a.clone()), (0, a.clone())]).is_err());
        for local in ["", "f", "/0", "f/", "f/00", "f/0/1", "f/0~", "f/0/site/", "f/0/site/00", "f/0/site/+1", "f/0/site/18446744073709551616", "::f/site/0"] {
            assert!(DeclaredSiteMap::new(id.clone(), &[(0, key("a.atto", local))]).is_err());
        }
        for unit in ["", "a::b", "a\nb", "/a.atto", "a//b.atto", "./a.atto", "a/../b.atto", "a\\b.atto", "C:a.atto", "a.atto/"] {
            assert!(DeclaredSiteMap::new(id.clone(), &[(0, key(unit, "f/0/site/0"))]).is_err());
        }
        let too_many = vec![(0, a.clone()); MAX_SITES + 1];
        assert!(DeclaredSiteMap::new(id.clone(), &too_many).is_err());
        let mut invalid = id.clone();
        invalid.artifact = "x".repeat(64);
        assert!(DeclaredSiteMap::new(invalid, &[]).is_err());
        for function in ["f/0", "Counter.receive/1", "f/1~2"] {
            assert!(DeclaredSiteMap::new(id.clone(), &[(0, key("a.atto", function))]).is_ok());
        }
        let edge = key("a.atto", "f/0/site/18446744073709551615");
        let map = DeclaredSiteMap::new(id.clone(), &[(u64::MAX, edge.clone())]).unwrap();
        assert_eq!(map.correlate(&id, Some(u64::MAX)), Ok(SiteMatch::DeclaredCandidate(&edge)));
    }
}
