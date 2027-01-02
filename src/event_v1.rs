//! Versioned, offline, structural event admission. No runtime control or provenance claims.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_EVENTS: usize = 10_000;
const VERSION: &str = "atto-debug-event-v1";
const KINDS: &[&str] = &["spawn", "send", "receive", "throw", "raise",
    "panic_notice", "restart", "stop", "cancel", "mailbox_pressure", "scheduler_delay", "catch", "suspend", "resume"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BuildIdentity {
    pub build: String,
    pub artifact: String,
    pub static_manifest: String,
    pub probe_map: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSummary {
    pub events: usize,
    pub streams: usize,
    pub actor_incarnations: usize,
    pub gap_intervals: usize,
    pub builds: usize,
    pub site_observations: usize,
}

pub(crate) fn id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 &&
        s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn decimal(s: &str) -> Result<u64, String> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) ||
        !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("noncanonical unsigned decimal".into());
    }
    s.parse().map_err(|_| "unsigned decimal overflow".into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventRecord {
    pub(crate) identity: BuildIdentity,
    pub(crate) instance: String,
    pub(crate) boot: String,
    pub(crate) sequence: u64,
    pub(crate) actor: String,
    pub(crate) incarnation: u64,
    pub(crate) kind: String,
    pub(crate) site: Option<u64>,
}

/// All identities are declared, not authenticated. A stream is instance + boot.
/// A site ordinal is local to its exact probe map; it is not a source position.
/// Reject the entire capture on malformed or inconsistent input.
pub fn summarize_v1(reader: impl BufRead) -> Result<EventSummary, String> {
    Ok(parse_capture(reader)?.0)
}

pub(crate) fn parse_capture(reader: impl BufRead) -> Result<(EventSummary, Vec<EventRecord>), String> {
    let mut records = Vec::new();
    let mut text = String::new();
    reader.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_BYTES { return Err("input budget exceeded".into()); }
    let mut streams = BTreeMap::<(&str, &str), (BuildIdentity, u64)>::new();
    let mut actors = BTreeSet::new();
    let mut builds = BTreeMap::<String, BuildIdentity>::new();
    let mut result = EventSummary { events: 0, streams: 0, actor_incarnations: 0,
        gap_intervals: 0, builds: 0, site_observations: 0 };
    for line in text.lines() {
        if result.events == MAX_EVENTS { return Err("event budget exceeded".into()); }
        let fields: Vec<_> = line.splitn(13, '\t').collect();
        let [version, instance, boot, build, artifact, manifest, map, sequence,
             actor, incarnation, kind, site] = fields.as_slice() else {
            return Err("expected twelve TSV fields".into());
        };
        if *version != VERSION || ![instance, boot, actor].iter().all(|s| id(s)) ||
            ![build, artifact, manifest, map].iter().all(|s| digest(s)) ||
            !KINDS.contains(kind) {
            return Err("invalid version, identity or kind".into());
        }
        let seq = decimal(sequence)?;
        let inc = decimal(incarnation)?;
        let site = if *site == "-" { None } else {
            let ordinal = decimal(site)?;
            result.site_observations += 1;
            Some(ordinal)
        };
        let identity = BuildIdentity { build: (*build).into(), artifact: (*artifact).into(),
            static_manifest: (*manifest).into(), probe_map: (*map).into() };
        if let Some(previous) = builds.get(*build) {
            if previous != &identity { return Err("conflicting declared build identity".into()); }
        } else {
            builds.insert(identity.build.clone(), identity.clone());
        }
        let key = (*instance, *boot);
        if let Some((previous, last)) = streams.get(&key) {
            if previous != &identity || seq <= *last {
                return Err("conflicting stream identity or non-increasing sequence".into());
            }
            if seq - *last > 1 { result.gap_intervals += 1; }
        }
        records.push(EventRecord {
            identity: identity.clone(), instance: (*instance).into(), boot: (*boot).into(),
            sequence: seq, actor: (*actor).into(), incarnation: inc,
            kind: (*kind).into(), site,
        });
        streams.insert(key, (identity, seq));
        actors.insert((*instance, *boot, *actor, inc));
        result.events += 1;
    }
    if result.events == 0 { return Err("empty event capture".into()); }
    result.streams = streams.len();
    result.actor_incarnations = actors.len();
    result.builds = builds.len();
    Ok((result, records))
}
