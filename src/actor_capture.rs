//! Turns a recording of a native program into `atto-debug-event-v1`, which names
//! the exact build, and into the probe map that leads from an event to AttoIndex.
//! Nothing is written unless all inputs belong together:
//!
//! recording -- program file -- build receipt -- compiled object -- compiler map
//! compiler map -- source and site keys -- AttoIndex snapshot
//!
//! These are comparisons of digests. They find a mix-up, not a forgery.
use crate::native_actor_events::{hexadecimal, sha256, ActorEventKind::*, ActorEvents, ActorSites, KINDS};
use crate::{event_v1::id, summarize_v1};
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorCapture {
    /// The events, as `atto-debug-event-v1`.
    pub events: String,
    /// The map from probe ordinals to sites, as `atto-debug-probe-map-v1`.
    pub probe_map: String,
}

fn text<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value.as_str().filter(|s| hexadecimal(s)).ok_or_else(|| format!("{what} is missing"))
}

/// `recording` is the file that `read_actor_events` read as `log`. `receipt` is
/// the `build-receipt.json` of the program, `map` the map that the compiler wrote
/// with its object, and `pins` the output of `atto-index site-pins UNIT`.
pub fn actor_capture(log: &ActorEvents, recording: &[u8], instance: &str, receipt: &[u8], map: &[u8], pins: &[u8])
    -> Result<ActorCapture, String> {
    let json = |bytes: &[u8], what: &str| serde_json::from_slice::<Value>(bytes).map_err(|e| format!("{what}: {e}"));
    if !id(instance) { return Err("the instance needs a name of letters, digits, `.`, `-` and `_`".into()); }
    // One stream has one build, and every version of an actor's code is another build.
    let mut images = log.images.values();
    let (Some(image), None) = (images.next(), images.next()) else {
        return Err("the recording must have exactly one code image: no old format and no hot upgrade".into());
    };
    let built = json(receipt, "the build receipt")?;
    if text(&built["binary_sha256"], "the program in the build receipt")? != image.sha256 {
        return Err("the recording is of another program than the build receipt".into());
    }
    let sites = ActorSites::read(map).map_err(|e| format!("the compiler map: {e}"))?;
    if sites.object.as_deref() != Some(text(&built["compiled_source_object_sha256"], "the object in the build receipt")?) {
        return Err("the program was built from another object than the compiler map".into());
    }
    if image.sites.as_ref() != Some(&sites.id) { return Err("the recording has other statements than the compiler map".into()); }

    let pins = json(pins, "the index pins")?;
    let pin = |name: &str| text(&pins[name], &format!("`{name}` in the index pins"));
    let (manifest, facts, config) = (pin("manifest_sha256")?, pin("facts_sha256")?, pin("config_sha256")?);
    let mut rows = String::new();
    for (row, key) in sites.keys.iter().enumerate() {
        let (unit, site) = key.split_once("::").ok_or("a site has no unit")?;
        let indexed = &pins["units"][unit];
        if indexed["source_sha256"].as_str() != Some(&sites.source) {
            return Err(format!("the index pins have another version of {unit}, or none"));
        }
        if !indexed["sites"].as_array().is_some_and(|all| all.iter().any(|one| one.as_str() == Some(key))) {
            return Err(format!("the index does not know the site {key}"));
        }
        let _ = writeln!(rows, "{row}\t{unit}\t{site}");
    }
    // A turn starts before the first statement of `receive`, and an actor ends and
    // restarts between statements. So these events name the function. Its key is the
    // compiler's: it is the front part of the key of each of its statements.
    let mut receives = BTreeMap::new();
    for key in &sites.keys {
        let Some((function, _)) = key.rsplit_once("/site/") else { continue; };
        let Some((unit, function)) = function.split_once("::") else { continue; };
        let Some(name) = function.strip_suffix(".receive/1") else { continue; };
        if log.actors.iter().any(|(actor, a)| *actor != 0 && a.name == name) && !receives.contains_key(name) {
            let row = sites.keys.len() + receives.len();
            receives.insert(name, row as u64);
            let _ = writeln!(rows, "{row}\t{unit}\t{function}");
        }
    }
    // Everything that the other digests depend on.
    let build = sha256(format!("atto-actor-build-v1\n{}\n{}\n{manifest}\n{facts}\n{config}\n", sha256(receipt), sha256(map)).as_bytes());
    let artifact = &image.sha256;
    let probe_map = format!("atto-debug-probe-map-v1\t{build}\t{artifact}\t{manifest}\t{facts}\t{config}\n{rows}");
    let probes = sha256(probe_map.as_bytes());

    // One run of the program is one boot.
    let boot = &sha256(recording)[..32];
    let mut events = String::new();
    for event in &log.events {
        let named = match event.actor { 0 => "main".into(), n => format!("{}-{n}", log.actors[&n].name) };
        let actor = if id(&named) { named } else { format!("actor-{}", event.actor) };
        let kind = KINDS.iter().find(|(_, kind)| *kind == event.kind).ok_or("unknown kind of event")?.0;
        let function = || match event.kind {
            Receive | Restart | Stop | Cancel => receives.get(log.actors[&event.actor].name.as_str()).copied(),
            _ => None,
        };
        let site = event.site.or_else(function).map_or_else(|| "-".into(), |row| row.to_string());
        let _ = writeln!(events, "atto-debug-event-v1\t{instance}\t{boot}\t{build}\t{artifact}\t{manifest}\t{probes}\t{}\t{actor}\t{}\t{kind}\t{site}",
            event.sequence, event.incarnation);
    }
    // The reader of that format has the last word, also about size.
    summarize_v1(events.as_bytes())?;
    Ok(ActorCapture { events, probe_map })
}
