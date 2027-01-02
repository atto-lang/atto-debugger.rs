//! Compiler-emitted probe sites.
//!
//! A sealed AOT executable contains a fixed table of probe sites (same ordinal
//! space and `semantic_id` as AttoCoverage's site map). Each site guards a call
//! into the agent with a single relaxed byte load; the debugger arms sites, it
//! never patches machine code.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteKind {
    FnEntry,
    FnExit,
    Statement,
    ActorSpawn,
    ActorSend,
    ActorReceive,
    ActorExit,
    SupervisorNotice,
    SupervisorRestart,
    SupervisorEscalate,
    /// A message crossing from one supervisor domain into another.
    BoundaryCross,
}

impl SiteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FnEntry => "fn.entry",
            Self::FnExit => "fn.exit",
            Self::Statement => "stmt",
            Self::ActorSpawn => "actor.spawn",
            Self::ActorSend => "actor.send",
            Self::ActorReceive => "actor.receive",
            Self::ActorExit => "actor.exit",
            Self::SupervisorNotice => "supervisor.notice",
            Self::SupervisorRestart => "supervisor.restart",
            Self::SupervisorEscalate => "supervisor.escalate",
            Self::BoundaryCross => "boundary.cross",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }
    pub const ALL: [SiteKind; 11] = [
        Self::FnEntry, Self::FnExit, Self::Statement, Self::ActorSpawn, Self::ActorSend,
        Self::ActorReceive, Self::ActorExit, Self::SupervisorNotice, Self::SupervisorRestart,
        Self::SupervisorEscalate, Self::BoundaryCross,
    ];
    /// Sites that participate in supervisor/actor boundary analysis.
    pub fn is_actor_boundary(self) -> bool {
        !matches!(self, Self::FnEntry | Self::FnExit | Self::Statement)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldTy { Int, Str, Bool }

/// A value the compiler makes readable at a site. Only declared, already
/// redacted fields are visible to probe programs; there is no object walk.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FieldDecl {
    pub name: String,
    pub ty: FieldTy,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SiteDecl {
    pub ordinal: u32,
    /// Build-stable semantic identifier shared with AttoIndex/AttoCoverage.
    pub semantic_id: String,
    pub kind: SiteKind,
    pub symbol: String,
    pub file: String,
    pub line: u32,
    #[serde(default)]
    pub fields: Vec<FieldDecl>,
}

impl SiteDecl {
    pub fn field_index(&self, name: &str) -> Option<(usize, FieldTy)> {
        self.fields.iter().position(|f| f.name == name).map(|i| (i, self.fields[i].ty))
    }
}

/// How a patch names its target sites. `SemanticId` and `Symbol` selectors are
/// portable across builds in a fleet; `Ordinal` is only valid for one exact
/// static manifest and is refused on mixed-build fleets.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", content = "value", rename_all = "snake_case")]
pub enum SiteSelector {
    Ordinal(u32),
    SemanticId(String),
    /// Glob over the symbol (`*` matches any run of characters).
    Symbol(String),
    Kind(SiteKind),
    /// Glob over the source file path.
    File(String),
    /// One source line, written `pay.atto:12`.
    Line { file: String, line: u32 },
}

impl SiteSelector {
    /// Parse the CLI form: `#12`, `id:<semantic>`, `fn:<glob>`, `kind:actor.send`,
    /// `file:<glob>`, `FILE:LINE`; a bare word is a symbol glob.
    pub fn parse(s: &str) -> Result<Self, String> {
        if let Some(n) = s.strip_prefix('#') {
            return n.parse().map(Self::Ordinal).map_err(|_| format!("bad ordinal `{s}`"));
        }
        if let Some(v) = s.strip_prefix("id:") { return Ok(Self::SemanticId(v.into())); }
        if let Some(v) = s.strip_prefix("fn:") { return Ok(Self::Symbol(v.into())); }
        if let Some(v) = s.strip_prefix("file:") { return Ok(Self::File(v.into())); }
        if let Some(v) = s.strip_prefix("kind:") {
            return SiteKind::parse(v).map(Self::Kind).ok_or_else(|| format!("unknown site kind `{v}`"));
        }
        if s.is_empty() { return Err("empty site selector".into()); }
        if let Some((file, line)) = s.rsplit_once(':') {
            if let (false, Ok(line)) = (file.is_empty(), line.parse()) { return Ok(Self::Line { file: file.into(), line }); }
        }
        Ok(Self::Symbol(s.into()))
    }
    pub fn matches(&self, site: &SiteDecl) -> bool {
        match self {
            Self::Ordinal(n) => site.ordinal == *n,
            Self::SemanticId(id) => glob(id, &site.semantic_id),
            Self::Symbol(g) => glob(g, &site.symbol),
            Self::Kind(k) => site.kind == *k,
            Self::File(g) => glob(g, &site.file),
            Self::Line { file, line } => site.line == *line && site.kind == SiteKind::Statement && names_file(file, &site.file),
        }
    }
    pub fn is_build_portable(&self) -> bool { !matches!(self, Self::Ordinal(_) | Self::Line { .. }) }
}

/// `pay.atto` names `src/pay.atto`, as in other debuggers; a glob also works.
pub fn names_file(wanted: &str, path: &str) -> bool {
    glob(wanted, path) || path.strip_suffix(wanted).is_some_and(|dir| dir.ends_with('/'))
}

/// Iterative glob with `*` only; linear-time backtracking on the last star.
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' { pi += 1; }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globbing() {
        assert!(glob("Worker.*", "Worker.handle"));
        assert!(glob("*handle", "Worker.handle"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(!glob("Worker", "Worker.handle"));
    }
    #[test]
    fn line_selectors_match_one_line_of_one_file() {
        let SiteSelector::Line { file, line } = SiteSelector::parse("src/pay.atto:12").unwrap() else { panic!() };
        assert_eq!((file.as_str(), line), ("src/pay.atto", 12));
        let site = |file: &str, line, kind| SiteDecl { ordinal: 0, semantic_id: String::new(), kind, symbol: "f".into(), file: file.into(), line, fields: vec![] };
        let s = SiteSelector::parse("pay.atto:12").unwrap();
        assert!(s.matches(&site("src/pay.atto", 12, SiteKind::Statement)));
        assert!(!s.matches(&site("src/pay.atto", 13, SiteKind::Statement)));
        assert!(!s.matches(&site("src/pay.atto", 12, SiteKind::FnEntry)));
        assert!(!s.matches(&site("src/repay.atto", 12, SiteKind::Statement)));
        assert_eq!(SiteSelector::parse("svc::call").unwrap(), SiteSelector::Symbol("svc::call".into()));
    }
    #[test]
    fn selector_parse() {
        assert_eq!(SiteSelector::parse("#7").unwrap(), SiteSelector::Ordinal(7));
        assert_eq!(SiteSelector::parse("kind:actor.send").unwrap(), SiteSelector::Kind(SiteKind::ActorSend));
        assert!(SiteSelector::parse("kind:nope").is_err());
        assert!(!SiteSelector::parse("#7").unwrap().is_build_portable());
        assert!(SiteSelector::parse("fn:Worker.*").unwrap().is_build_portable());
    }
}

/// Offline lookup only: caller must independently authenticate the executable,
/// build identity and actual compiler-emitted table. Never use this result as
/// authority to activate a probe or access a live process.
pub fn resolve_recorded_site<'a>(
    expected: &crate::wire::BuildIdentity,
    observed: &crate::wire::BuildIdentity,
    expected_artifact: &str,
    observed_artifact: &str,
    sites: &'a [SiteDecl],
    event: &crate::wire::Event,
) -> Result<&'a SiteDecl, &'static str> {
    let digest = |s: &str| {
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if expected != observed
        || !digest(&expected.static_manifest_sha256)
        || !digest(expected_artifact)
        || expected_artifact != observed_artifact
        || expected.compiler.is_empty()
        || expected.instance.is_empty()
        || expected.boot_id.is_empty()
        || expected.profile.is_empty()
        || expected.pid == 0
    {
        return Err("incompatible recorded build identity");
    }
    if sites.is_empty() || sites.len() > 100_000 {
        return Err("invalid site inventory size");
    }
    let mut ordinals = std::collections::BTreeSet::new();
    let mut semantic_ids = std::collections::BTreeSet::new();
    let mut matched = None;
    for site in sites {
        if site.semantic_id.is_empty()
            || site.semantic_id.len() > 512
            || site.symbol.is_empty()
            || site.file.is_empty()
            || site.line == 0
            || !ordinals.insert(site.ordinal)
            || !semantic_ids.insert(site.semantic_id.as_str())
        {
            return Err("invalid or duplicate site identity");
        }
        if site.ordinal == event.site {
            matched = Some(site);
        }
    }
    let site = matched.ok_or("event ordinal absent from exact site inventory")?;
    if site.kind != event.kind || site.symbol != event.symbol {
        return Err("event disagrees with declared site");
    }
    Ok(site)
}

#[cfg(test)]
mod recorded_site_tests {
    use super::*;
    use crate::wire::{BuildIdentity, Event};

    fn build() -> BuildIdentity {
        BuildIdentity {
            compiler: "attoc-rs@fixture".into(),
            static_manifest_sha256: "a".repeat(64),
            profile: "sealed-aot".into(),
            instance: "fixture-instance".into(),
            boot_id: "boot-1".into(),
            pid: 42,
        }
    }

    fn site() -> SiteDecl {
        SiteDecl {
            ordinal: 1,
            semantic_id: "s1".into(),
            kind: SiteKind::ActorSend,
            symbol: "Worker.send".into(),
            file: "src/worker.atto".into(),
            line: 7,
            fields: vec![],
        }
    }

    fn event() -> Event {
        Event {
            seq: 1,
            unix_ms: 0,
            patch: "fixture".into(),
            site: 1,
            kind: SiteKind::ActorSend,
            symbol: "Worker.send".into(),
            message: None,
            level: None,
            fields: serde_json::Map::new(),
            ctx: serde_json::Map::new(),
        }
    }

    #[test]
    fn only_exact_build_and_consistent_ordinal_can_resolve() {
        let expected = build();
        let artifact = "b".repeat(64);
        let sites = [site()];
        let e = event();
        assert_eq!(
            resolve_recorded_site(&expected, &expected, &artifact, &artifact, &sites, &e)
                .unwrap().semantic_id,
            "s1"
        );
        for field in 0..6 {
            let mut actual = expected.clone();
            match field {
                0 => actual.compiler.push('x'),
                1 => actual.static_manifest_sha256 = "c".repeat(64),
                2 => actual.profile.push('x'),
                3 => actual.instance.push('x'),
                4 => actual.boot_id.push('x'),
                _ => actual.pid += 1,
            }
            assert!(resolve_recorded_site(
                &expected, &actual, &artifact, &artifact, &sites, &e
            ).is_err());
        }
        assert!(resolve_recorded_site(
            &expected, &expected, &artifact, &"c".repeat(64), &sites, &e
        ).is_err());
        let mut wrong = event();
        wrong.kind = SiteKind::ActorReceive;
        assert!(resolve_recorded_site(
            &expected, &expected, &artifact, &artifact, &sites, &wrong
        ).is_err());
        let duplicates = [site(), site()];
        assert!(resolve_recorded_site(
            &expected, &expected, &artifact, &artifact, &duplicates, &e
        ).is_err());
        let mut duplicate_id = site();
        duplicate_id.ordinal = 2;
        assert!(resolve_recorded_site(
            &expected, &expected, &artifact, &artifact, &[site(), duplicate_id], &e
        ).is_err());
    }
}
