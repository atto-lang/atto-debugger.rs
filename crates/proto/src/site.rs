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
}

impl SiteSelector {
    /// Parse the CLI form: `#12`, `id:<semantic>`, `fn:<glob>`, `kind:actor.send`,
    /// `file:<glob>`; a bare word is a symbol glob.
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
        Ok(Self::Symbol(s.into()))
    }
    pub fn matches(&self, site: &SiteDecl) -> bool {
        match self {
            Self::Ordinal(n) => site.ordinal == *n,
            Self::SemanticId(id) => glob(id, &site.semantic_id),
            Self::Symbol(g) => glob(g, &site.symbol),
            Self::Kind(k) => site.kind == *k,
            Self::File(g) => glob(g, &site.file),
        }
    }
    pub fn is_build_portable(&self) -> bool { !matches!(self, Self::Ordinal(_)) }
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
    fn selector_parse() {
        assert_eq!(SiteSelector::parse("#7").unwrap(), SiteSelector::Ordinal(7));
        assert_eq!(SiteSelector::parse("kind:actor.send").unwrap(), SiteSelector::Kind(SiteKind::ActorSend));
        assert!(SiteSelector::parse("kind:nope").is_err());
        assert!(!SiteSelector::parse("#7").unwrap().is_build_portable());
        assert!(SiteSelector::parse("fn:Worker.*").unwrap().is_build_portable());
    }
}
