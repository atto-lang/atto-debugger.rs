//! Canary cohorts: limit a patch to a stable subset of requests.
//!
//! Membership is a pure function of the request context and a per-patch salt,
//! so the same user lands in (or out of) the cohort on every instance of a
//! fleet without any coordination between instances.

use serde::{Deserialize, Serialize};

/// Per-request context the runtime propagates with actor messages (the same
/// baggage a tracing system carries). Values should already be pseudonymous.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestCtx {
    pub user: Option<String>,
    pub tenant: Option<String>,
    pub request: Option<String>,
    /// Actor type currently executing.
    pub actor: Option<String>,
    /// Actor instance id currently executing.
    pub actor_id: Option<u64>,
    /// Supervisor path, e.g. `/root/http/pool`.
    pub supervisor: Option<String>,
    #[serde(default)]
    pub tags: Vec<(String, String)>,
}

impl RequestCtx {
    pub fn tag(&self, key: &str) -> Option<&str> {
        self.tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Cohort {
    All,
    /// Stable percentage of requests keyed by user (falls back to tenant, then request id).
    /// `basis_points` is 0..=10000 (100 = 1%).
    Percent { basis_points: u32 },
    Users { ids: Vec<String> },
    Tenants { ids: Vec<String> },
    Actor { actor_type: String },
    /// Supervisor path prefix.
    Supervisor { prefix: String },
    Tag { key: String, value: String },
    And { all: Vec<Cohort> },
}

/// Maximum nesting/size so cohort evaluation stays bounded on the probe path.
pub const MAX_COHORT_TERMS: usize = 16;

impl Cohort {
    /// CLI form: `all`, `pct:5` (percent, decimals allowed), `users:a,b`,
    /// `tenants:acme`, `actor:Worker`, `sup:/root/http`, `tag:k=v`; join with `+` for AND.
    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() { return Err("empty cohort".into()); }
        if parts.len() > MAX_COHORT_TERMS { return Err("too many cohort terms".into()); }
        let mut terms = parts.into_iter().map(Self::parse_one).collect::<Result<Vec<_>, _>>()?;
        Ok(if terms.len() == 1 { terms.pop().unwrap() } else { Self::And { all: terms } })
    }

    fn parse_one(s: &str) -> Result<Self, String> {
        let list = |v: &str| v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect::<Vec<_>>();
        if s == "all" { return Ok(Self::All); }
        if let Some(v) = s.strip_prefix("pct:") {
            let pct: f64 = v.trim_end_matches('%').parse().map_err(|_| format!("bad percent `{v}`"))?;
            if !(0.0..=100.0).contains(&pct) { return Err(format!("percent out of range `{v}`")); }
            return Ok(Self::Percent { basis_points: (pct * 100.0).round() as u32 });
        }
        if let Some(v) = s.strip_prefix("users:") { return Ok(Self::Users { ids: list(v) }); }
        if let Some(v) = s.strip_prefix("tenants:") { return Ok(Self::Tenants { ids: list(v) }); }
        if let Some(v) = s.strip_prefix("actor:") { return Ok(Self::Actor { actor_type: v.into() }); }
        if let Some(v) = s.strip_prefix("sup:") { return Ok(Self::Supervisor { prefix: v.into() }); }
        if let Some(v) = s.strip_prefix("tag:") {
            let (k, val) = v.split_once('=').ok_or("tag cohort needs key=value")?;
            return Ok(Self::Tag { key: k.into(), value: val.into() });
        }
        Err(format!("unknown cohort `{s}`"))
    }

    pub fn validate(&self) -> Result<(), String> {
        fn count(c: &Cohort) -> usize {
            match c { Cohort::And { all } => 1 + all.iter().map(count).sum::<usize>(), _ => 1 }
        }
        if count(self) > MAX_COHORT_TERMS { return Err("cohort too large".into()); }
        if let Self::Percent { basis_points } = self {
            if *basis_points > 10_000 { return Err("basis_points > 10000".into()); }
        }
        Ok(())
    }

    pub fn contains(&self, ctx: &RequestCtx, salt: u64) -> bool {
        match self {
            Self::All => true,
            Self::Percent { basis_points } => {
                let key = ctx.user.as_deref().or(ctx.tenant.as_deref()).or(ctx.request.as_deref());
                match key {
                    // No stable key: never sample anonymous traffic into a canary.
                    None => *basis_points >= 10_000,
                    Some(k) => bucket(k, salt) < *basis_points,
                }
            }
            Self::Users { ids } => ctx.user.as_ref().is_some_and(|u| ids.iter().any(|i| i == u)),
            Self::Tenants { ids } => ctx.tenant.as_ref().is_some_and(|t| ids.iter().any(|i| i == t)),
            Self::Actor { actor_type } => ctx.actor.as_deref() == Some(actor_type.as_str()),
            Self::Supervisor { prefix } => ctx.supervisor.as_deref().is_some_and(|s| s.starts_with(prefix.as_str())),
            Self::Tag { key, value } => ctx.tag(key) == Some(value.as_str()),
            Self::And { all } => all.iter().all(|c| c.contains(ctx, salt)),
        }
    }
}

/// Stable bucket in 0..10000. FNV-1a then a splitmix finalizer: deterministic
/// across processes, platforms and builds (unlike `std` hashers).
pub fn bucket(key: &str, salt: u64) -> u32 {
    (stable_hash(key.as_bytes(), salt) % 10_000) as u32
}

pub fn stable_hash(bytes: &[u8], salt: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ salt;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn user(u: &str) -> RequestCtx { RequestCtx { user: Some(u.into()), ..Default::default() } }

    #[test]
    fn percent_is_stable_and_roughly_proportional() {
        let c = Cohort::parse("pct:10").unwrap();
        let inside = (0..20_000).filter(|i| c.contains(&user(&format!("u{i}")), 42)).count();
        assert!((1_700..2_300).contains(&inside), "{inside}");
        for i in 0..100 {
            let u = user(&format!("u{i}"));
            assert_eq!(c.contains(&u, 42), c.contains(&u, 42));
        }
        // Monotone: a 10% cohort is a superset of the 1% cohort with the same salt.
        let small = Cohort::parse("pct:1").unwrap();
        for i in 0..5_000 {
            let u = user(&format!("u{i}"));
            if small.contains(&u, 7) { assert!(c.contains(&u, 7)); }
        }
    }

    #[test]
    fn anonymous_traffic_is_excluded_from_partial_canaries() {
        let anon = RequestCtx::default();
        assert!(!Cohort::parse("pct:99").unwrap().contains(&anon, 1));
        assert!(Cohort::parse("pct:100").unwrap().contains(&anon, 1));
    }

    #[test]
    fn conjunctions_and_tags() {
        let c = Cohort::parse("tenants:acme + tag:canary=1").unwrap();
        let mut ctx = RequestCtx { tenant: Some("acme".into()), ..Default::default() };
        assert!(!c.contains(&ctx, 0));
        ctx.tags.push(("canary".into(), "1".into()));
        assert!(c.contains(&ctx, 0));
        assert!(Cohort::parse("pct:101").is_err());
        assert!(Cohort::parse("bogus").is_err());
    }

    #[test]
    fn hash_is_pinned() {
        // Changing the hash would silently reshuffle live canaries across a fleet upgrade.
        assert_eq!(stable_hash(b"", 0), 17_665_956_581_633_026_203);
        assert_eq!(bucket("alice", 0), 572);
        assert_eq!(bucket("alice", 1), 6595);
    }
}
