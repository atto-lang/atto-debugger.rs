//! Turns a recording of a native program into `atto-debug-event-v1`, which names
//! the exact build, and into the probe maps that lead from an event to AttoIndex.
//! Code that a hot upgrade loaded is another build, with events of its own stream.
//! Nothing is written unless all inputs belong together:
//!
//! recording -- program file -- build receipt -- compiled object -- compiler map
//! compiler map -- source and site keys -- AttoIndex snapshot
//!
//! A loaded image has no build receipt. The recording names its list of statements,
//! and that is compared with the compiler map.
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
    /// The maps from probe ordinals to sites, as `atto-debug-probe-map-v1`, in the
    /// order of the images.
    pub probe_maps: Vec<String>,
}

fn text<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value.as_str().filter(|s| hexadecimal(s)).ok_or_else(|| format!("{what} is missing"))
}

/// The compiler map of one code image, and the output of `atto-index site-pins UNIT`
/// for an index of its source.
#[derive(Debug, Clone, Copy)]
pub struct ImageFiles<'a> {
    pub map: &'a [u8],
    pub pins: &'a [u8],
}

/// `recording` is the file that `read_actor_events` read as `log`. `receipt` is
/// the `build-receipt.json` of the program. `files` are those of the program and
/// then of each image that it loaded, by rising number.
pub fn actor_capture(log: &ActorEvents, recording: &[u8], instance: &str, receipt: &[u8], files: &[ImageFiles<'_>])
    -> Result<ActorCapture, String> {
    if !id(instance) { return Err("the instance needs a name of letters, digits, `.`, `-` and `_`".into()); }
    let program = log.images.get(&1).ok_or("the recording does not name its program: the format is too old")?;
    let built: Value = json(receipt, "the build receipt")?;
    if text(&built["binary_sha256"], "the program in the build receipt")? != program.sha256 {
        return Err("the recording is of another program than the build receipt".into());
    }
    let object = text(&built["compiled_source_object_sha256"], "the object in the build receipt")?;
    if files.len() != log.images.len() {
        let numbers: Vec<_> = log.images.keys().map(u64::to_string).collect();
        return Err(format!("a compiler map and index pins are needed for each code image: {}", numbers.join(", ")));
    }

    // One run of the program is one boot, and each image has a part of it.
    let boot = &sha256(recording)[..32];
    let (mut probe_maps, mut heads) = (Vec::new(), BTreeMap::new());
    for ((&number, image), &ImageFiles { map, pins }) in log.images.iter().zip(files) {
        let wrong = |e: String| if files.len() > 1 { format!("image {number}: {e}") } else { e };
        let sites = ActorSites::read(map).map_err(|e| wrong(format!("the compiler map: {e}")))?;
        if number == 1 && sites.object.as_deref() != Some(object) {
            return Err(wrong("the program was built from another object than the compiler map".into()));
        }
        if image.sites.as_ref() != Some(&sites.id) { return Err(wrong("the recording has other statements than the compiler map".into())); }
        let pinned = Pins::read(pins).map_err(wrong)?;
        let (rows, receives) = rows(log, &sites, &pinned).map_err(wrong)?;
        // Everything that the other digests depend on.
        let Pins { manifest, facts, config, .. } = &pinned;
        let origin = if number == 1 { sha256(receipt) } else { format!("image\t{}", image.sha256) };
        let build = sha256(format!("atto-actor-build-v1\n{origin}\n{}\n{manifest}\n{facts}\n{config}\n", sha256(map)).as_bytes());
        let artifact = &image.sha256;
        let probe_map = format!("atto-debug-probe-map-v1\t{build}\t{artifact}\t{manifest}\t{facts}\t{config}\n{rows}");
        let part = if number == 1 { boot.to_owned() } else { format!("{boot}-{number}") };
        let head = format!("atto-debug-event-v1\t{instance}\t{part}\t{build}\t{artifact}\t{manifest}\t{}", sha256(probe_map.as_bytes()));
        heads.insert(number, (head, receives));
        probe_maps.push(probe_map);
    }

    let mut events = String::new();
    for event in &log.events {
        let named = match event.actor { 0 => "main".into(), n => format!("{}-{n}", log.actors[&n].name) };
        let actor = if id(&named) { named } else { format!("actor-{}", event.actor) };
        let kind = KINDS.iter().find(|(_, kind)| *kind == event.kind).ok_or("unknown kind of event")?.0;
        let (head, receives) = heads.get(&event.image).ok_or("an event of an unknown code image")?;
        let function = || match event.kind {
            Receive | Restart | Stop | Cancel => receives.get(log.actors[&event.actor].name.as_str()).copied(),
            _ => None,
        };
        let site = event.site.or_else(function).map_or_else(|| "-".into(), |row| row.to_string());
        let _ = writeln!(events, "{head}\t{}\t{actor}\t{}\t{kind}\t{site}", event.sequence, event.incarnation);
    }
    // The reader of that format has the last word, also about size.
    summarize_v1(events.as_bytes())?;
    Ok(ActorCapture { events, probe_maps })
}

fn json(bytes: &[u8], what: &str) -> Result<Value, String> { serde_json::from_slice(bytes).map_err(|e| format!("{what}: {e}")) }

/// What `atto-index site-pins` wrote.
struct Pins { manifest: String, facts: String, config: String, units: Value }
impl Pins {
    fn read(pins: &[u8]) -> Result<Self, String> {
        let mut pins = json(pins, "the index pins")?;
        let pin = |name: &str| text(&pins[name], &format!("`{name}` in the index pins")).map(String::from);
        let (manifest, facts, config) = (pin("manifest_sha256")?, pin("facts_sha256")?, pin("config_sha256")?);
        Ok(Self { manifest, facts, config, units: pins["units"].take() })
    }
}

/// The rows of a probe map, and the row of the `receive` function of each actor.
fn rows(log: &ActorEvents, sites: &ActorSites, pins: &Pins) -> Result<(String, BTreeMap<String, u64>), String> {
    let mut rows = String::new();
    for (row, key) in sites.keys.iter().enumerate() {
        let (unit, site) = key.split_once("::").ok_or("a site has no unit")?;
        let indexed = &pins.units[unit];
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
            receives.insert(name.to_owned(), row as u64);
            let _ = writeln!(rows, "{row}\t{unit}\t{function}");
        }
    }
    Ok((rows, receives))
}
